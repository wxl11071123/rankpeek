package io.rankpeek.service;

import io.rankpeek.exception.LcuException;
import io.rankpeek.model.AuthInfo;
import com.fasterxml.jackson.databind.DeserializationFeature;
import com.fasterxml.jackson.databind.ObjectMapper;
import lombok.Getter;
import lombok.extern.slf4j.Slf4j;
import okhttp3.*;
import org.springframework.stereotype.Service;

import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLSocketFactory;
import javax.net.ssl.TrustManager;
import javax.net.ssl.X509TrustManager;
import java.io.IOException;
import java.security.cert.X509Certificate;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionException;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.locks.ReentrantLock;
import java.util.function.Consumer;

/**
 * LCU HTTP 客户端
 * 提供与英雄联盟客户端通信的 HTTP 接口
 */
@Service
@Slf4j
public class LcuHttpClient {

    private static final String CONNECTION_CHECK_URI = "lol-gameflow/v1/gameflow-phase";

    /**
     * GET 结果的秒级缓存窗口。
     *
     * **为什么要缓存**：一个 /session/data 请求会把同一份 LCU 数据重复拉六次左右
     * （GameFlowService / SummonerService / 段位各自独立取），实测后端每秒 2.3 次 LCU 调用。
     * LCU 走的是本地 HTTPS，每次都占线程 + 反序列化，客户端启动/切换期间还会刷一堆 warn。
     *
     * 取 1.2 秒：比前端 5 秒轮询短一个数量级 —— 玩家看到的仍然是"这次请求的数据"，
     * 只是同一个请求里不再重复拉同一份。
     */
    private static final long GET_CACHE_TTL_MS = 1200;
    private static final int GET_CACHE_MAX_ENTRIES = 256;

    /** URI -> 最近一次成功的原始响应体。 */
    private final Map<String, CachedBody> getCache = new ConcurrentHashMap<>();
    /** URI -> 正在进行的请求（单飞：并发取同一份数据只发一次）。 */
    private final Map<String, CompletableFuture<String>> inFlightGets = new ConcurrentHashMap<>();

    private record CachedBody(String body, long at) {}

    private final OkHttpClient httpClient;
    private final OkHttpClient connectionCheckClient;

    @Getter
    private final ObjectMapper objectMapper;

    @Getter
    private volatile AuthInfo authInfo;
    @Getter
    private volatile String lastConnectionFailureReason;
    private final ReentrantLock authLock = new ReentrantLock();
    private final List<Consumer<AuthInfo>> authListeners = new CopyOnWriteArrayList<>();

    public LcuHttpClient() {
        this.objectMapper = new ObjectMapper();
        this.objectMapper.configure(DeserializationFeature.FAIL_ON_UNKNOWN_PROPERTIES, false);

        this.httpClient = trustedClientBuilder()
                .connectTimeout(10, TimeUnit.SECONDS)
                .readTimeout(30, TimeUnit.SECONDS)
                .writeTimeout(30, TimeUnit.SECONDS)
                .build();
        this.connectionCheckClient = trustedClientBuilder()
                .connectTimeout(2, TimeUnit.SECONDS)
                .readTimeout(2, TimeUnit.SECONDS)
                .writeTimeout(2, TimeUnit.SECONDS)
                .build();
    }

    private OkHttpClient.Builder trustedClientBuilder() {
        X509TrustManager trustManager = createTrustAllTrustManager();
        return new OkHttpClient.Builder()
                .sslSocketFactory(createTrustAllSslSocketFactory(trustManager), trustManager)
                .hostnameVerifier((hostname, session) -> true);
    }

    /**
     * 创建信任所有证书的 SSLSocketFactory
     */
    private SSLSocketFactory createTrustAllSslSocketFactory(X509TrustManager trustManager) {
        try {
            SSLContext sslContext = SSLContext.getInstance("TLS");
            sslContext.init(null, new TrustManager[]{trustManager}, new java.security.SecureRandom());
            return sslContext.getSocketFactory();
        } catch (Exception e) {
            throw new RuntimeException("创建 SSL 上下文失败", e);
        }
    }

    /**
     * 创建信任所有证书的 TrustManager
     */
    private X509TrustManager createTrustAllTrustManager() {
        return new X509TrustManager() {
            @Override
            public void checkClientTrusted(X509Certificate[] chain, String authType) {}

            @Override
            public void checkServerTrusted(X509Certificate[] chain, String authType) {}

            @Override
            public X509Certificate[] getAcceptedIssuers() {
                return new X509Certificate[0];
            }
        };
    }

    /**
     * 注册 LCU 认证变化监听器（例如资源服务需要在拿到认证后补拉游戏数据）
     */
    public void addAuthListener(Consumer<AuthInfo> listener) {
        if (listener != null) {
            authListeners.add(listener);
        }
    }

    /**
     * 接收前端推送的 LCU 认证信息
     */
    public void setAuthInfo(AuthInfo info) {
        boolean changed = false;
        authLock.lock();
        try {
            if (info != null && info.isValid()) {
                changed = authInfo == null || !info.getPort().equals(authInfo.getPort())
                        || !info.getToken().equals(info.getToken());
                authInfo = info;
                if (changed) {
                    log.info("LCU 认证信息已由前端推送更新: port={}", info.getPort());
                }
            }
        } finally {
            authLock.unlock();
        }

        if (changed) {
            notifyAuthListeners(info);
        }
    }

    private void notifyAuthListeners(AuthInfo info) {
        for (Consumer<AuthInfo> listener : authListeners) {
            try {
                listener.accept(info);
            } catch (Exception e) {
                log.warn("LCU 认证监听器执行失败: {}", e.getMessage());
            }
        }
    }

    /**
     * 获取或刷新认证信息
     */
    public AuthInfo getOrRefreshAuth() {
        authLock.lock();
        try {
            return authInfo;
        } finally {
            authLock.unlock();
        }
    }

    /**
     * 检查 LCU 是否已连接
     */
    public boolean isConnected() {
        try {
            AuthInfo auth = getOrRefreshAuth();
            if (auth == null || !auth.isValid()) {
                lastConnectionFailureReason = "LCU auth not found";
                return false;
            }

            if (probeLcuConnection(auth)) {
                lastConnectionFailureReason = null;
                return true;
            }

            lastConnectionFailureReason = "LCU connection probe failed";
            return false;
        } catch (Exception e) {
            lastConnectionFailureReason = "LCU connection check exception: " + e.getMessage();
            log.debug("LCU connection check failed: {}", e.getMessage());
            return false;
        }
    }

    private boolean probeLcuConnection(AuthInfo auth) {
        Request request = new LcuRequestBuilder(auth)
                .uri(CONNECTION_CHECK_URI)
                .get()
                .build(null);

        try (Response response = connectionCheckClient.newCall(request).execute()) {
            if (response.isSuccessful()) {
                return true;
            }
            lastConnectionFailureReason = "LCU probe failed: status=" + response.code() + ", port=" + auth.getPort();
            log.debug("LCU connection probe failed: status={}, port={}", response.code(), auth.getPort());
            return false;
        } catch (IOException e) {
            lastConnectionFailureReason = "LCU probe IO failed: port=" + auth.getPort() + ", error=" + e.getMessage();
            log.debug("LCU connection probe IO failed: port={}, error={}", auth.getPort(), e.getMessage());
            return false;
        }
    }

    /**
     * 发送 GET 请求（带秒级缓存 + 单飞，见 GET_CACHE_TTL_MS）。
     */
    public <T> T get(String uri, Class<T> responseType) {
        return convertBody(fetchBody(uri), responseType);
    }

    /**
     * 取一个 URI 的原始响应体：先看缓存，再走单飞。
     *
     * 单飞的意义：同一个 URI 并发取时只真正请求一次，其它线程等这一次的结果。
     * 失败**不缓存**，所以 LCU 恢复后下一拍就能拿到数据。
     */
    private String fetchBody(String uri) {
        long now = System.currentTimeMillis();
        CachedBody cached = getCache.get(uri);
        if (cached != null && now - cached.at() < GET_CACHE_TTL_MS) {
            return cached.body();
        }

        CompletableFuture<String> mine = new CompletableFuture<>();
        CompletableFuture<String> running = inFlightGets.putIfAbsent(uri, mine);
        if (running != null) {
            try {
                return running.join();
            } catch (CompletionException e) {
                Throwable cause = e.getCause() != null ? e.getCause() : e;
                if (cause instanceof RuntimeException runtimeException) {
                    throw runtimeException;
                }
                throw new LcuException("LCU GET 失败: " + uri + " - " + cause.getMessage());
            }
        }

        try {
            String body = executeWithRetry(() -> doGetBody(uri));
            if (body != null) {
                putCache(uri, body);
            }
            mine.complete(body);
            return body;
        } catch (Throwable t) {
            mine.completeExceptionally(t);
            if (t instanceof RuntimeException runtimeException) {
                throw runtimeException;
            }
            if (t instanceof Error error) {
                throw error;
            }
            throw new LcuException("LCU GET 失败: " + uri + " - " + t.getMessage());
        } finally {
            inFlightGets.remove(uri, mine);
        }
    }

    private void putCache(String uri, String body) {
        if (getCache.size() >= GET_CACHE_MAX_ENTRIES) {
            // 条目很少（实际只有十来个 URI），超了这个数说明 URI 里带了会变的路径段，
            // 那就别让它无界增长 —— 直接清空，下一拍重新缓存。
            getCache.clear();
        }
        getCache.put(uri, new CachedBody(body, System.currentTimeMillis()));
    }

    /**
     * 发送 POST 请求
     */
    public <T> T post(String uri, Object body, Class<T> responseType) {
        return executeWithRetry(() -> doPost(uri, body, responseType));
    }

    /**
     * 发送 PUT 请求
     */
    public <T> T put(String uri, Object body, Class<T> responseType) {
        return executeWithRetry(() -> doPut(uri, body, responseType));
    }

    /**
     * 发送 PATCH 请求
     */
    public <T> T patch(String uri, Object body, Class<T> responseType) {
        return executeWithRetry(() -> doPatch(uri, body, responseType));
    }

    /**
     * 发送 DELETE 请求
     */
    public <T> T delete(String uri, Class<T> responseType) {
        return executeWithRetry(() -> doDelete(uri, responseType));
    }

    /**
     * 获取二进制数据（如图片）
     */
    public byte[] getBytes(String uri) {
        AuthInfo auth = getOrRefreshAuth();
        if (auth == null) {
            log.warn("无法获取 LCU 认证信息");
            return null;
        }

        String url = auth.buildUrl(uri);
        Request request = new Request.Builder()
                .url(url)
                .addHeader("Authorization", auth.toBasicAuth())
                .get()
                .build();

        log.debug("LCU GET bytes: {}", uri);

        try (Response response = httpClient.newCall(request).execute()) {
            ResponseBody responseBody = response.body();
            if (!response.isSuccessful() || responseBody == null) {
                log.warn("获取资源失败: {} - {}", uri, response.code());
                return null;
            }
            return responseBody.bytes();
        } catch (IOException e) {
            log.error("获取资源失败: {} - {}", uri, e.getMessage());
            return null;
        }
    }

    // ========== 内部实现 ==========

    /** 真正发一次 GET，返回原始响应体（不含反序列化）。 */
    private String doGetBody(String uri) throws IOException {
        AuthInfo auth = getOrRefreshAuth();
        if (auth == null) {
            throw new LcuException("无法获取 LCU 认证信息，请确保游戏客户端已启动");
        }

        Request request = new LcuRequestBuilder(auth)
                .uri(uri)
                .get()
                .build(null);

        log.debug("LCU GET: {}", uri);
        try (Response response = httpClient.newCall(request).execute()) {
            ResponseBody responseBody = response.body();

            if (!response.isSuccessful()) {
                String errorBody = responseBody != null ? responseBody.string() : "无响应体";
                throw new LcuException("LCU 请求失败: " + response.code() + " - " + errorBody);
            }
            return responseBody != null ? responseBody.string() : null;
        }
    }

    /** 把原始响应体按调用方要的类型转出来（与原来 executeRequest 里的规则完全一致）。 */
    private <T> T convertBody(String bodyString, Class<T> responseType) {
        if (responseType == Void.class || responseType == void.class) {
            return null;
        }
        if (bodyString == null) {
            return null;
        }
        // 处理字符串类型返回
        if (responseType == String.class) {
            // 去除 JSON 字符串的引号
            if (bodyString.startsWith("\"") && bodyString.endsWith("\"")) {
                bodyString = bodyString.substring(1, bodyString.length() - 1);
            }
            @SuppressWarnings("unchecked")
            T result = (T) bodyString;
            return result;
        }
        try {
            return objectMapper.readValue(bodyString, responseType);
        } catch (IOException e) {
            throw new LcuException("LCU 响应解析失败: " + e.getMessage());
        }
    }

    private <T> T doPost(String uri, Object body, Class<T> responseType) throws IOException {
        AuthInfo auth = getOrRefreshAuth();
        if (auth == null) {
            throw new LcuException("无法获取 LCU 认证信息，请确保游戏客户端已启动");
        }

        String jsonBody = body != null ? objectMapper.writeValueAsString(body) : "{}";

        Request request = new LcuRequestBuilder(auth)
                .uri(uri)
                .post(body)
                .build(jsonBody);

        log.debug("LCU POST: {} body={}", uri, jsonBody);
        return executeRequest(request, responseType);
    }

    private <T> T doPut(String uri, Object body, Class<T> responseType) throws IOException {
        AuthInfo auth = getOrRefreshAuth();
        if (auth == null) {
            throw new LcuException("无法获取 LCU 认证信息，请确保游戏客户端已启动");
        }

        String jsonBody = body != null ? objectMapper.writeValueAsString(body) : "{}";

        Request request = new LcuRequestBuilder(auth)
                .uri(uri)
                .put(body)
                .build(jsonBody);

        log.debug("LCU PUT: {}", uri);
        return executeRequest(request, responseType);
    }

    private <T> T doPatch(String uri, Object body, Class<T> responseType) throws IOException {
        AuthInfo auth = getOrRefreshAuth();
        if (auth == null) {
            throw new LcuException("无法获取 LCU 认证信息，请确保游戏客户端已启动");
        }

        String jsonBody = body != null ? objectMapper.writeValueAsString(body) : "{}";

        Request request = new LcuRequestBuilder(auth)
                .uri(uri)
                .patch(body)
                .build(jsonBody);

        log.debug("LCU PATCH: {}", uri);
        return executeRequest(request, responseType);
    }

    private <T> T doDelete(String uri, Class<T> responseType) throws IOException {
        AuthInfo auth = getOrRefreshAuth();
        if (auth == null) {
            throw new LcuException("无法获取 LCU 认证信息，请确保游戏客户端已启动");
        }

        Request request = new LcuRequestBuilder(auth)
                .uri(uri)
                .delete()
                .build(null);

        log.debug("LCU DELETE: {}", uri);
        return executeRequest(request, responseType);
    }

    private <T> T executeRequest(Request request, Class<T> responseType) throws IOException {
        try (Response response = httpClient.newCall(request).execute()) {
            ResponseBody responseBody = response.body();

            if (!response.isSuccessful()) {
                String errorBody = responseBody != null ? responseBody.string() : "无响应体";
                throw new LcuException("LCU 请求失败: " + response.code() + " - " + errorBody);
            }

            if (responseType == Void.class || responseType == void.class) {
                return null;
            }

            if (responseBody == null) {
                return null;
            }

            String bodyString = responseBody.string();

            // 处理字符串类型返回
            if (responseType == String.class) {
                // 去除 JSON 字符串的引号
                if (bodyString.startsWith("\"") && bodyString.endsWith("\"")) {
                    bodyString = bodyString.substring(1, bodyString.length() - 1);
                }
                @SuppressWarnings("unchecked")
                T result = (T) bodyString;
                return result;
            }

            return objectMapper.readValue(bodyString, responseType);
        }
    }

    /**
     * 带重试的执行
     */
    /**
     * 带重试的执行。
     *
     * <p>两处降噪（2026-10-18）：</p>
     * <ul>
     *   <li><b>4xx 不重试</b>：4xx 是"这个请求本身不对/当前没有这个东西"，重试不会变好。
     *       最典型的是不在对局时 gameflow session 返回 {@code 404 RPC_ERROR}，而主进程
     *       每 5 秒就问一次阶段 —— 每次重试等于把 LCU 调用翻倍、日志翻倍。</li>
     *   <li><b>重试细节降到 DEBUG</b>：这两行原来每 5 秒刷一次 WARN（一天一万七千行），
     *       而调用方本来就会按自己的语义记录失败。</li>
     * </ul>
     */
    private <T> T executeWithRetry(LcuRequest<T> request) {
        Exception lastException = null;

        for (int i = 0; i < 2; i++) {
            try {
                return request.execute();
            } catch (IOException e) {
                lastException = e;
                if (i == 0) {
                    log.debug("LCU 请求 IO 异常，重试({}/2): {}", i + 1, e.getMessage());
                }
            } catch (LcuException e) {
                lastException = e;
                if (isNonRetryableClientError(e)) {
                    throw e;
                }
                if (e.getMessage() != null && e.getMessage().contains("LCU 请求失败")) {
                    if (i == 0) {
                        log.debug("LCU 请求返回错误，重试({}/2): {}", i + 1, e.getMessage());
                    }
                } else {
                    throw e;
                }
            }
        }

        throw new LcuException("LCU 请求失败(已重试): " + (lastException != null ? lastException.getMessage() : "未知错误"), lastException);
    }

    /** 消息形如 {@code LCU 请求失败: 404 - {...}}：4xx 直接判定为"不要重试"。 */
    private static boolean isNonRetryableClientError(LcuException e) {
        String message = e.getMessage();
        String prefix = "LCU 请求失败: ";
        if (message == null || !message.startsWith(prefix)) {
            return false;
        }
        String rest = message.substring(prefix.length());
        int space = rest.indexOf(' ');
        String code = space > 0 ? rest.substring(0, space) : rest;
        try {
            int status = Integer.parseInt(code);
            return status >= 400 && status < 500;
        } catch (NumberFormatException ignored) {
            return false;
        }
    }

    @FunctionalInterface
    private interface LcuRequest<T> {
        T execute() throws IOException;
    }

}
