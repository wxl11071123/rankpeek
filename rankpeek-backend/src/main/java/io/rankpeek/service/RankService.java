package io.rankpeek.service;

import io.rankpeek.cache.MatchHistoryCacheRepository;
import io.rankpeek.model.Rank;
import com.github.benmanes.caffeine.cache.Cache;
import com.github.benmanes.caffeine.cache.Caffeine;
import jakarta.annotation.PostConstruct;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.ObjectProvider;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.stereotype.Service;

import java.util.Locale;
import java.util.Optional;
import java.util.concurrent.TimeUnit;

/**
 * 段位数据服务
 * 提供召唤师段位信息查询功能
 *
 * <p>缓存/退避设计（前端每 5 秒轮询 /session/data 会走到这里）：</p>
 * <ul>
 *   <li>成功结果的"新鲜窗口"：{@link #FRESH_WINDOW_MILLIS} 内直接返回内存缓存，不再打 LCU；</li>
 *   <li>失败负缓存：404 / RPC_ERROR / LCU 不可用等同类失败，{@link #FAILURE_BACKOFF_MILLIS} 内不再重试；</li>
 *   <li>失败日志抑制：同一 puuid 的 WARN 每 {@link #FAILURE_LOG_SUPPRESS_MILLIS} 最多一条，堆栈只进 DEBUG；</li>
 *   <li>兜底链保持不变：内存缓存 -> 本地 H2 缓存（写本地缓存只在成功拉到新数据时发生）。</li>
 * </ul>
 */
@Slf4j
@Service
public class RankService {

    /** 成功结果的新鲜窗口：窗口内直接返回内存缓存（5 秒轮询下约 6 次请求才会真正打一次 LCU）。 */
    static final long FRESH_WINDOW_MILLIS = 30_000L;
    /** 失败负缓存窗口：同类失败 30 秒内不再重复打 LCU。 */
    static final long FAILURE_BACKOFF_MILLIS = 30_000L;
    /** 同一 puuid 的失败 WARN 抑制窗口（堆栈只在 DEBUG 输出）。 */
    static final long FAILURE_LOG_SUPPRESS_MILLIS = 5 * 60_000L;
    /** 内存兜底缓存有效期：比新鲜窗口长，LCU 失败时还能拿旧数据顶一下。 */
    private static final long MEMORY_CACHE_TTL_MINUTES = 5L;
    private static final int CACHE_MAX_SIZE = 500;
    private static final int PUUID_PREFIX_LENGTH = 8;

    private final LcuHttpClient lcuHttpClient;
    private final MatchHistoryCacheRepository cacheRepository;
    private final Object initLock = new Object();

    /** puuid -> 最近一次成功拉到的段位（兜底用）。 */
    private volatile Cache<String, Rank> rankCache;
    /** puuid -> 最近一次成功打 LCU 的时间戳，用于判断新鲜窗口。 */
    private volatile Cache<String, Long> rankFetchedAt;
    /** puuid -> 失败负缓存；存在即表示处于退避窗口，不要再打 LCU。 */
    private volatile Cache<String, Long> rankFailureBackoff;
    /** puuid -> 上次失败 WARN 的时间戳，用于日志抑制。 */
    private volatile Cache<String, Long> rankFailureLogAt;

    @Autowired
    public RankService(LcuHttpClient lcuHttpClient,
                       ObjectProvider<MatchHistoryCacheRepository> cacheRepositoryProvider) {
        this(lcuHttpClient, cacheRepositoryProvider.getIfAvailable());
    }

    public RankService(LcuHttpClient lcuHttpClient) {
        this(lcuHttpClient, (MatchHistoryCacheRepository) null);
    }

    public RankService(LcuHttpClient lcuHttpClient, MatchHistoryCacheRepository cacheRepository) {
        this.lcuHttpClient = lcuHttpClient;
        this.cacheRepository = cacheRepository;
    }

    @PostConstruct
    public void init() {
        synchronized (initLock) {
            this.rankCache = Caffeine.newBuilder()
                    .maximumSize(CACHE_MAX_SIZE)
                    .expireAfterWrite(MEMORY_CACHE_TTL_MINUTES, TimeUnit.MINUTES)
                    .build();
            this.rankFetchedAt = Caffeine.newBuilder()
                    .maximumSize(CACHE_MAX_SIZE)
                    .expireAfterWrite(MEMORY_CACHE_TTL_MINUTES, TimeUnit.MINUTES)
                    .build();
            this.rankFailureBackoff = Caffeine.newBuilder()
                    .maximumSize(CACHE_MAX_SIZE)
                    .expireAfterWrite(FAILURE_BACKOFF_MILLIS, TimeUnit.MILLISECONDS)
                    .build();
            this.rankFailureLogAt = Caffeine.newBuilder()
                    .maximumSize(CACHE_MAX_SIZE)
                    .expireAfterWrite(FAILURE_LOG_SUPPRESS_MILLIS, TimeUnit.MILLISECONDS)
                    .build();
        }
        log.info("段位服务初始化完成");
    }

    /**
     * 获取召唤师段位信息。
     *
     * <p>成功路径才会写内存缓存和本地缓存；失败（含 404 / RPC_ERROR）只做 30 秒负缓存退避，
     * 不会每 5 秒重试一次，也不会因为本地缓存不可用而影响段位展示。</p>
     */
    public Rank getRankByPuuid(String puuid) {
        ensureInitialized();
        if (puuid == null || puuid.isBlank()) {
            return null;
        }

        Rank fresh = findFreshRank(puuid);
        if (fresh != null) {
            return fresh;
        }

        // 30 秒负缓存窗口内直接走兜底，别再打 LCU（404 / RPC_ERROR / 客户端未启动都算）。
        if (isInFailureBackoff(puuid)) {
            return findFallbackRank(puuid).orElse(null);
        }

        try {
            String uri = String.format("lol-ranked/v1/ranked-stats/%s", puuid);
            Rank rank = lcuHttpClient.get(uri, Rank.class);
            logRank(rank);
            if (rank != null) {
                rememberSuccess(puuid, rank);
                saveRankToLocalCache(puuid, rank);
                return rank;
            }
            // 200 但空响应：按失败处理，短暂退避后再说。
            recordFailure(puuid, FailureKind.EMPTY_RESPONSE, null);
            return findFallbackRank(puuid).orElse(null);
        } catch (Exception e) {
            recordFailure(puuid, classifyFailure(e), e);
            Optional<Rank> fallback = findFallbackRank(puuid);
            if (fallback.isPresent()) {
                return fallback.get();
            }
            if (e instanceof RuntimeException runtimeException) {
                throw runtimeException;
            }
            throw new RuntimeException(e);
        }
    }

    /**
     * 新鲜度检查：只有"成功拉到且未超过新鲜窗口"的缓存才算命中。
     * 从本地库兜底出来的数据不刷新新鲜时间戳，退出负缓存后仍会尝试重新打 LCU。
     */
    private Rank findFreshRank(String puuid) {
        Cache<String, Rank> cache = this.rankCache;
        Cache<String, Long> fetchedAt = this.rankFetchedAt;
        if (cache == null || fetchedAt == null) {
            return null;
        }
        Rank rank = cache.getIfPresent(puuid);
        if (rank == null) {
            return null;
        }
        Long lastFetch = fetchedAt.getIfPresent(puuid);
        if (lastFetch == null || System.currentTimeMillis() - lastFetch >= FRESH_WINDOW_MILLIS) {
            return null;
        }
        log.debug("段位缓存命中: puuid={}", puuidPrefix(puuid));
        return rank;
    }

    private boolean isInFailureBackoff(String puuid) {
        Cache<String, Long> backoff = this.rankFailureBackoff;
        return backoff != null && backoff.getIfPresent(puuid) != null;
    }

    private void rememberSuccess(String puuid, Rank rank) {
        Cache<String, Rank> cache = this.rankCache;
        if (cache != null) {
            cache.put(puuid, rank);
        }
        Cache<String, Long> fetchedAt = this.rankFetchedAt;
        if (fetchedAt != null) {
            fetchedAt.put(puuid, System.currentTimeMillis());
        }
        Cache<String, Long> backoff = this.rankFailureBackoff;
        if (backoff != null) {
            backoff.invalidate(puuid);
        }
        Cache<String, Long> logAt = this.rankFailureLogAt;
        if (logAt != null) {
            logAt.invalidate(puuid);
        }
    }

    /**
     * 记录一次失败：进入 30 秒负缓存，并按 5 分钟窗口抑制重复 WARN。
     * 堆栈只进 DEBUG —— 线上一天 276 万行日志里 82% 是这些堆栈帧。
     */
    private void recordFailure(String puuid, FailureKind kind, Exception error) {
        Cache<String, Long> backoff = this.rankFailureBackoff;
        if (backoff != null) {
            backoff.put(puuid, System.currentTimeMillis());
        }

        String rootCause = error == null ? "empty response" : rootCauseSummary(error);
        Cache<String, Long> logAt = this.rankFailureLogAt;
        boolean alreadyLogged = logAt != null && logAt.getIfPresent(puuid) != null;
        if (!alreadyLogged) {
            if (logAt != null) {
                logAt.put(puuid, System.currentTimeMillis());
            }
            log.warn("Failed to fetch rank from LCU; backing off for {}s (puuid={}, kind={}, rootCause={})",
                    FAILURE_BACKOFF_MILLIS / 1000,
                    puuidPrefix(puuid),
                    kind,
                    rootCause);
            if (error != null) {
                log.debug("Rank LCU failure detail, puuid={}", puuidPrefix(puuid), error);
            }
        } else {
            log.debug("Rank LCU failure suppressed, puuid={}, kind={}, rootCause={}",
                    puuidPrefix(puuid),
                    kind,
                    rootCause);
        }
    }

    private FailureKind classifyFailure(Exception error) {
        String message = error.getMessage() == null ? "" : error.getMessage();
        String upper = message.toUpperCase(Locale.ROOT);
        if (upper.contains("404") || upper.contains("RPC_ERROR") || upper.contains("NOT_FOUND")) {
            return FailureKind.NOT_FOUND;
        }
        if (message.contains("LCU 认证") || upper.contains("AUTH")) {
            return FailureKind.LCU_UNAVAILABLE;
        }
        return FailureKind.LCU_ERROR;
    }

    private Optional<Rank> findFallbackRank(String puuid) {
        Cache<String, Rank> cache = this.rankCache;
        Rank memoryRank = cache == null ? null : cache.getIfPresent(puuid);
        if (memoryRank != null) {
            return Optional.of(memoryRank);
        }

        Optional<Rank> databaseRank = findCachedRank(puuid);
        if (databaseRank.isPresent() && cache != null) {
            // 本地库兜底数据不刷新新鲜时间戳：退出负缓存后还会尝试重新打 LCU。
            cache.put(puuid, databaseRank.get());
        }
        return databaseRank;
    }

    private Optional<Rank> findCachedRank(String puuid) {
        if (cacheRepository == null) {
            return Optional.empty();
        }
        return cacheRepository.findRank(puuid);
    }

    private void saveRankToLocalCache(String puuid, Rank rank) {
        if (cacheRepository != null) {
            cacheRepository.saveRank(puuid, rank);
        }
    }

    private void logRank(Rank rank) {
        if (!log.isDebugEnabled() || rank == null || rank.getQueueMap() == null) {
            return;
        }
        if (rank.getQueueMap().getRankedSolo5x5() != null) {
            var solo = rank.getQueueMap().getRankedSolo5x5();
            log.debug("单双排段位原始数据 - tier: {}, wins: {}, losses: {}, games: {}",
                    solo.getTier(), solo.getWins(), solo.getLosses(), solo.getGames());
        }
        if (rank.getQueueMap().getRankedFlexSr() != null) {
            var flex = rank.getQueueMap().getRankedFlexSr();
            log.debug("灵活组排段位原始数据 - tier: {}, wins: {}, losses: {}, games: {}",
                    flex.getTier(), flex.getWins(), flex.getLosses(), flex.getGames());
        }
    }

    private String rootCauseSummary(Throwable error) {
        Throwable current = error;
        while (current.getCause() != null) {
            current = current.getCause();
        }
        String message = current.getMessage();
        if (message == null || message.isBlank()) {
            message = error.getMessage();
        }
        if (message == null || message.isBlank()) {
            message = current.getClass().getSimpleName();
        }
        return current.getClass().getSimpleName() + ": " + message;
    }

    private String puuidPrefix(String puuid) {
        if (puuid == null || puuid.isBlank()) {
            return "null";
        }
        return puuid.substring(0, Math.min(PUUID_PREFIX_LENGTH, puuid.length()));
    }

    private void ensureInitialized() {
        if (rankCache == null || rankFetchedAt == null
                || rankFailureBackoff == null || rankFailureLogAt == null) {
            init();
        }
    }

    /**
     * 刷新指定召唤师段位缓存（内存 + 新鲜时间 + 失败退避一起清掉，下一次请求会真正打 LCU）。
     */
    public void refreshCache(String puuid) {
        ensureInitialized();
        Cache<String, Rank> cache = this.rankCache;
        if (cache != null) {
            cache.invalidate(puuid);
        }
        Cache<String, Long> fetchedAt = this.rankFetchedAt;
        if (fetchedAt != null) {
            fetchedAt.invalidate(puuid);
        }
        Cache<String, Long> backoff = this.rankFailureBackoff;
        if (backoff != null) {
            backoff.invalidate(puuid);
        }
    }

    /**
     * 刷新所有缓存
     */
    public void refreshAllCache() {
        ensureInitialized();
        Cache<String, Rank> cache = this.rankCache;
        if (cache != null) {
            cache.invalidateAll();
        }
        Cache<String, Long> fetchedAt = this.rankFetchedAt;
        if (fetchedAt != null) {
            fetchedAt.invalidateAll();
        }
        Cache<String, Long> backoff = this.rankFailureBackoff;
        if (backoff != null) {
            backoff.invalidateAll();
        }
    }

    /** LCU 段位接口的失败类型，仅用于日志定级和排查，退避策略统一 30 秒。 */
    enum FailureKind {
        /** 404 / RPC_ERROR：玩家不在该队列或接口不可用，重试没有意义。 */
        NOT_FOUND,
        /** LCU 客户端未启动 / 认证不可用。 */
        LCU_UNAVAILABLE,
        /** 200 但响应体为空。 */
        EMPTY_RESPONSE,
        /** 其它 LCU 调用错误。 */
        LCU_ERROR
    }
}
