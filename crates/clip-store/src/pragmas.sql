PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA temp_store = MEMORY;
PRAGMA busy_timeout = 5000;
PRAGMA cache_size = -16000; -- 16MB 页缓存
PRAGMA mmap_size = 67108864; -- 64MB 内存映射读加速
