-- 公告的展示方式。
--   panel = 只进铃铛面板（默认，等于历史行为）
--   modal = 启动时弹窗；用户关掉后记在本地，不再重复弹
--
-- 默认值给 'panel'，老公告的行为完全不变。
ALTER TABLE announcements ADD COLUMN display TEXT NOT NULL DEFAULT 'panel';
