-- 下载计数：按「天 / 请求类型 / 文件」聚合。
-- 只记聚合量，不含任何用户信息（没有 IP、没有安装 ID、没有 UA）。
create table if not exists download_hits (
  day text not null,
  kind text not null,
  file text not null,
  hits integer not null default 0,
  first_seen_at text not null,
  updated_at text not null,
  primary key (day, kind, file)
);

create index if not exists idx_download_hits_day on download_hits (day);
