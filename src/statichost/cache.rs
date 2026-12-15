//! 导出目录快照: 文件索引 + 按需填充的文件内容缓存 (HTML 与小静态文件共用)

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{PoisonError, RwLock};

use super::file::CachedFile;

/// 内容缓存的默认总量上限
const DEFAULT_CACHE_MAX_BYTES: i64 = 64 << 20;

/// 导出目录在某一时刻的快照。路径解析的存在性判断全部走索引, 未命中请求 (扫描器打随机路径)
/// 不产生 stat 系统调用; 快照整体替换 (reload), `files` 构建后只读
pub(super) struct Snapshot {
    /// 普通文件集合, key 为相对导出根、以 `/` 开头的斜杠路径 (区分大小写)
    files: HashSet<String>,
    /// 内容缓存总量上限; 负值表示不缓存内容
    max_bytes: i64,
    cache: RwLock<Cache>,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<String, Slot>,
    bytes: i64,
}

enum Slot {
    Cached(CachedFile),
    /// 不进缓存的文件 (超过单文件上限, 或写入时总量已满), 记下大小; 本快照内不再尝试
    Bypass(u64),
}

/// [`Snapshot::lookup`] 的结果
pub(super) enum Lookup {
    Hit(CachedFile),
    /// 还没读过
    Miss,
    /// 不走缓存, 每次读盘; 已知文件大小时携带
    Bypass(Option<u64>),
}

impl Snapshot {
    /// 遍历导出目录建立文件索引; 指向普通文件的符号链接收录, 符号链接目录不展开
    pub(super) fn build(root: &Path, max_bytes: i64) -> io::Result<Self> {
        // 遍历不跟随符号链接, Root 本身是链接时先解析
        let resolved = fs::canonicalize(root)?;
        let mut files = HashSet::new();
        walk(&resolved, "", &mut files)?;
        let max_bytes = if max_bytes == 0 {
            DEFAULT_CACHE_MAX_BYTES
        } else {
            max_bytes
        };
        Ok(Self {
            files,
            max_bytes,
            cache: RwLock::default(),
        })
    }

    pub(super) fn contains(&self, key: &str) -> bool {
        self.files.contains(key)
    }

    pub(super) fn lookup(&self, key: &str) -> Lookup {
        if self.max_bytes < 0 {
            return Lookup::Bypass(None);
        }
        let cache = self.cache.read().unwrap_or_else(PoisonError::into_inner);
        match cache.entries.get(key) {
            Some(Slot::Cached(file)) => Lookup::Hit(file.clone()),
            Some(Slot::Bypass(len)) => Lookup::Bypass(Some(*len)),
            None => Lookup::Miss,
        }
    }

    /// 写入缓存并返回应当使用的那一份; 并发首读时以先入缓存者为准。放不下 (总量达到上限)
    /// 时原样返回 `file` 并把该文件标记为不走缓存, 不做淘汰
    pub(super) fn store(&self, key: &str, file: CachedFile) -> CachedFile {
        let mut cache = self.cache.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(Slot::Cached(existing)) = cache.entries.get(key) {
            return existing.clone();
        }
        let len = i64::try_from(file.len()).unwrap_or(i64::MAX);
        let slot = if cache.bytes.saturating_add(len) <= self.max_bytes {
            cache.bytes += len;
            Slot::Cached(file.clone())
        } else {
            Slot::Bypass(file.len() as u64)
        };
        cache.entries.insert(key.to_owned(), slot);
        file
    }

    /// 标记 `key` 不走缓存 (文件超过单文件上限)
    pub(super) fn bypass(&self, key: &str, len: u64) {
        let mut cache = self.cache.write().unwrap_or_else(PoisonError::into_inner);
        cache.entries.entry(key.to_owned()).or_insert(Slot::Bypass(len));
    }
}

fn walk(dir: &Path, prefix: &str, files: &mut HashSet<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        // 非 UTF-8 文件名无法被 UTF-8 请求路径命中, 跳过
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let key = format!("{prefix}/{name}");
        let ft = entry.file_type()?;
        if ft.is_dir() {
            walk(&entry.path(), &key, files)?;
        } else if ft.is_symlink() {
            // 只收录指向普通文件的链接; 链接目录与断链跳过
            if fs::metadata(entry.path()).is_ok_and(|m| m.is_file()) {
                files.insert(key);
            }
        } else if ft.is_file() {
            files.insert(key);
        }
    }
    Ok(())
}
