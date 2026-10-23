package io.rankpeek.hextech.aramgg;

/**
 * 自采数据包里的英雄榜一行（champions.json 的 {@code stats} 块）。
 *
 * <p>字段形状与 {@link AramggAugmentStat} 保持一致：{@code win_rate} / {@code pick_rate}
 * 是**字符串格式的小数**（如 {@code "0.6089"}），{@code num_games} 是样本场次，
 * {@code rank} 是按胜率排的名次。解析失败一律降级为"无数据"，不抛异常。
 */
public record AramggChampionStat(
        long championId,
        String winRate,
        String pickRate,
        String numGames,
        String rank,
        String source,
        String region
) {
}
