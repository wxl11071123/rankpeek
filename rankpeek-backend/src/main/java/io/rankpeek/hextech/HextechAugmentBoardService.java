package io.rankpeek.hextech;

import io.rankpeek.hextech.aramgg.AramggAugmentStat;
import io.rankpeek.hextech.aramgg.AramggDataService;
import io.rankpeek.service.AssetService;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.stereotype.Service;

import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.function.ToDoubleFunction;

/**
 * 强化榜取数：优先自采数据包，自采不可用时回退 101。
 *
 * <p><b>优先级</b>：{@link AramggDataService} 里下发的自采数据包（globalStats，来源标识
 * {@code rankpeek-self}）→ 自采包没有数据时回退到 {@link HextechDataService} 的 101 排行榜快照。
 * 回退链是刻意保留的：自采包下载失败/被清盘时，前端仍然有数可看，只是 {@code /status}
 * 的 source 会变回 {@code 101.qq.com}。
 *
 * <p><b>字段映射（踩过的坑，别改）</b>：自采包的 {@code win_rate} / {@code pick_rate}
 * 是**字符串格式的小数**（如 {@code "0.5424"}），而 {@link HextechAugmentBoardRow}
 * 期待的是 {@code double} 小数（{@code 0.5424}，**不是** 54.24）。
 * 所以这里只做「字符串 → double」，**不乘 100**；若上游哪天误传百分数（值 &gt; 1），
 * 会除以 100 兜底并记一条 warn，避免整榜数字放大 100 倍。
 *
 * <p><b>名次</b>：自采包只给 win_rate / pick_rate / num_games，没有 win_rank / use_rank，
 * 因此胜率名次、选取率名次在这里按数值现算（并列按 augmentId 升序保证稳定）；
 * 名次变化（winRankChange / pickRankChange）自采包没有对应字段，统一给 0。
 * 自采包也没有 bestChampionIds，给空数组，前端应容忍空。
 */
@Slf4j
@Service
@RequiredArgsConstructor
public class HextechAugmentBoardService {

    /** 自采数据包的来源标识，{@code /status} 里直接展示。 */
    public static final String SOURCE_SELF = "rankpeek-self";

    /** 本地定义里只有官方内部标识、没有中文名的强化，统一显示成这个。 */
    static final String UNKNOWN_NAME = "未知强化";

    private final HextechDataService dataService;
    private final AramggDataService aramggDataService;
    private final AssetService assetService;

    /** 一次取数的结果：真实来源 + 数据日期（统一 yyyyMMdd）+ 数据版本 + 行。 */
    public record Board(String source, String dataDate, String dataVersion, List<HextechAugmentBoardRow> rows) {

        public int size() {
            return rows.size();
        }
    }

    /** 当前是否在用自采数据包。 */
    public boolean usingSelfData() {
        return !aramggDataService.globalStats().isEmpty();
    }

    /** 取强化榜：自采优先，101 兜底。 */
    public Board board() {
        List<HextechAugmentBoardRow> selfRows = buildSelfRows();
        if (!selfRows.isEmpty()) {
            return new Board(SOURCE_SELF, normalizeDate(aramggDataService.statsDate()),
                    aramggDataService.dataVersion(), selfRows);
        }
        HextechSnapshot snapshot = dataService.getSnapshot();
        List<HextechAugmentBoardRow> fallback = snapshot.augments().stream().map(this::fromRank).toList();
        return new Board(snapshot.source(), normalizeDate(snapshot.dataDate()), null, fallback);
    }

    // ---------------- 自采包 ----------------

    private List<HextechAugmentBoardRow> buildSelfRows() {
        List<AramggAugmentStat> stats = aramggDataService.globalStats();
        if (stats.isEmpty()) {
            return List.of();
        }
        List<Row> parsed = new ArrayList<>(stats.size());
        for (AramggAugmentStat stat : stats) {
            Double winRate = fraction(stat.winRate());
            Double pickRate = fraction(stat.pickRate());
            if (winRate == null || pickRate == null) {
                log.debug("自采包强化 {} 缺少 win_rate/pick_rate，跳过", stat.augmentId());
                continue;
            }
            parsed.add(new Row(stat.augmentId(), winRate, pickRate, metadata(stat.augmentId()),
                    integer(stat.winRankDelta()), integer(stat.useRankDelta()),
                    championIds(stat.bestChampionIds())));
        }
        if (parsed.isEmpty()) {
            return List.of();
        }
        Map<Long, Integer> winRanks = rankBy(parsed, Row::winRate);
        Map<Long, Integer> pickRanks = rankBy(parsed, Row::pickRate);

        List<HextechAugmentBoardRow> rows = new ArrayList<>(parsed.size());
        for (Row row : parsed) {
            rows.add(new HextechAugmentBoardRow(
                    row.id(),
                    row.meta().name(),
                    row.meta().rarity(),
                    row.meta().description(),
                    row.meta().iconPath(),
                    row.winRate(),
                    winRanks.getOrDefault(row.id(), 0),
                    row.winRankChange() == null ? 0 : row.winRankChange(),
                    row.pickRate(),
                    pickRanks.getOrDefault(row.id(), 0),
                    row.pickRankChange() == null ? 0 : row.pickRankChange(),
                    row.bestChampionIds()));
        }
        rows.sort(Comparator.comparingInt(HextechAugmentBoardRow::winRank)
                .thenComparingLong(HextechAugmentBoardRow::augmentId));
        return rows;
    }

    /** 按某个数值字段降序排名（1 起），并列按 id 升序，保证结果稳定。 */
    private Map<Long, Integer> rankBy(List<Row> rows, ToDoubleFunction<Row> value) {
        List<Row> sorted = new ArrayList<>(rows);
        sorted.sort(Comparator.comparingDouble(value).reversed().thenComparingLong(Row::id));
        Map<Long, Integer> ranks = new HashMap<>(sorted.size() * 2);
        for (int i = 0; i < sorted.size(); i++) {
            ranks.put(sorted.get(i).id(), i + 1);
        }
        return ranks;
    }

    /** 自采包的字符串小数 → double 小数。&gt; 1 视为百分数，折算回小数。 */
    private Double fraction(String raw) {
        if (raw == null || raw.isBlank()) {
            return null;
        }
        try {
            double value = Double.parseDouble(raw.trim());
            if (Double.isNaN(value) || value < 0) {
                return null;
            }
            return value > 1.0d ? value / 100.0d : value;
        } catch (NumberFormatException e) {
            return null;
        }
    }

    private Integer integer(String raw) {
        if (raw == null || raw.isBlank()) {
            return null;
        }
        try {
            return Integer.parseInt(raw.trim());
        } catch (NumberFormatException e) {
            return null;
        }
    }

    // ---------------- 101 回退 ----------------

    private HextechAugmentBoardRow fromRank(HextechAugmentRank rank) {
        Meta meta = metadata(rank.augmentId());
        return new HextechAugmentBoardRow(
                rank.augmentId(),
                meta.name(),
                meta.rarity(),
                meta.description(),
                meta.iconPath(),
                rank.winRate(),
                rank.winRank(),
                rank.winRankChange(),
                rank.pickRate(),
                rank.pickRank(),
                rank.pickRankChange(),
                rank.bestChampionIds());
    }

    // ---------------- 公共 ----------------

    private Meta metadata(long augmentId) {
        AssetService.AugmentMetadata augment = assetService.getAugmentMetadata(augmentId).orElse(null);
        String description = null;
        if (augment != null) {
            description = hasText(augment.tooltip()) ? augment.tooltip() : augment.description();
        }
        return new Meta(
                displayName(augment == null ? null : augment.name()),
                augment == null ? null : augment.rarity(),
                description,
                assetService.getAugmentIconPath(augmentId));
    }

    /** 101 是 yyyyMMdd，自采包是 yyyy-MM-dd；对外统一成 yyyyMMdd。 */
    static String normalizeDate(String date) {
        if (date == null) {
            return null;
        }
        String trimmed = date.trim();
        if (trimmed.length() == 10 && trimmed.charAt(4) == '-') {
            return trimmed.replace("-", "");
        }
        return trimmed.isEmpty() ? null : trimmed;
    }

    /**
     * 强化显示名清洗。
     *
     * <p>有些强化在本地 LCU 定义里只有官方内部标识（例如 3176 的
     * {@code GoH_PentakillAug_Generic_BlankName}），直接显示对用户没有意义，
     * 统一换成「未知强化」；**不跳过这一行**，榜里不能出现空洞。
     */
    private String displayName(String raw) {
        if (raw == null || raw.isBlank()) {
            return UNKNOWN_NAME;
        }
        // 纯 ASCII + 下划线 = 官方内部 id，不是给人看的名字
        if (raw.indexOf('_') >= 0 && raw.matches("[A-Za-z0-9_]+")) {
            return UNKNOWN_NAME;
        }
        return raw;
    }

    private boolean hasText(String value) {
        return value != null && !value.isBlank();
    }

    private record Meta(String name, String rarity, String description, String iconPath) {
    }

    private record Row(long id, double winRate, double pickRate, Meta meta,
                       Integer winRankChange, Integer pickRankChange, List<Long> bestChampionIds) {
    }

    /**
     * {@code "223,36,50"} → {@code List.of(223L, 36L, 50L)}。
     *
     * <p>自采包从 2026-10-22 起带这个字段（按"相对英雄自身胜率的提升值"取前 6）。
     * 旧包没有 → null → 返回空数组，前端那列留空即可，不要炸。
     */
    private List<Long> championIds(String raw) {
        if (raw == null || raw.isBlank()) {
            return List.of();
        }
        List<Long> ids = new ArrayList<>();
        for (String part : raw.split(",")) {
            String trimmed = part.trim();
            if (trimmed.isEmpty()) {
                continue;
            }
            try {
                ids.add(Long.parseLong(trimmed));
            } catch (NumberFormatException ignored) {
                // 单个坏值不影响整行
            }
        }
        return ids;
    }
}
