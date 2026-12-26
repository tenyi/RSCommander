//! SMB 網址解析（`smb://[domain;][user@]host[:port][/share[/path]]`）與原生掛載整合。
//!
//! 實作「原生優先，無原生則退回純 Rust `smb2`」策略：
//! - Linux：先檢查 `/proc/mounts`（`cifs`/`smb3`）與 GVFS 目錄（`$XDG_RUNTIME_DIR/gvfs`）
//!   是否已掛載；未掛載時若系統具備 `gio` / `gvfsd-smb`，優先透過 `gio mount` 原生掛載。
//! - Windows：標準埠且無須額外帳密時，優先嘗試原生 UNC 路徑（`\\host\share\...`）。
//! - macOS：優先偵測已掛載於 `/Volumes/*` 的 `smbfs` 磁碟區。
//! - 任一平台若無原生支援、不適用（例如只輸入 `smb://host` 列出分享清單）或原生掛載不可用，
//!   一律回傳 [`NativeSmbResult::Unavailable`]，由上層無縫改用內建純 Rust `smb2` 連線。

use std::path::{Path, PathBuf};

use super::remote::{RemoteCredentials, RemoteProfile, RemoteProtocol, normalize_remote_path};

/// SMB 預設 TCP 連接埠。
pub const DEFAULT_SMB_PORT: u16 = 445;

/// 解析後的 `smb://` 網址。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmbUrl {
    /// 選填網域或工作群組（來自 `DOMAIN;user@` 或 `DOMAIN\user@`）。
    pub domain: Option<String>,
    /// 選填使用者名稱。
    pub username: Option<String>,
    /// 主機名稱或 IP（IPv6 不含中括號）。
    pub host: String,
    /// TCP 連接埠（預設 445）。
    pub port: u16,
    /// 分享名稱（例如 `docs`）；若只輸入 `smb://host` 則為 `None`。
    pub share: Option<String>,
    /// 分享內的相對 POSIX 路徑（不含前後 `/`，例如 `projects/2026` 或空字串）。
    pub subpath: String,
}

/// 嘗試以系統原生方式連線／掛載 SMB 的結果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeSmbResult {
    /// 原生掛載成功或已存在，直接以本機目錄開啟。
    Mounted(PathBuf),
    /// 原生後端可用但伺服器要求驗證，請提示使用者輸入帳密。
    AuthRequired(String),
    /// 已提供帳密，但伺服器明確拒絕驗證。
    AuthFailed(String),
    /// 無原生支援或不適用，應退回內建純 Rust `smb2`。
    Unavailable,
}

/// 從使用者輸入的帳號欄位拆出 `(domain, username)`，支援 `DOMAIN\user` 與 `DOMAIN;user`。
pub fn split_smb_user_domain(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }
    if let Some((dom, user)) = trimmed.split_once('\\').or_else(|| trimmed.split_once(';')) {
        (dom.trim().to_string(), user.trim().to_string())
    } else {
        (String::new(), trimmed.to_string())
    }
}

/// 拆解遠端 POSIX 路徑為 `(share, subpath)`；根目錄 `/` 回傳 `None`。
pub fn split_smb_remote_dir(remote_dir: &str) -> Option<(String, String)> {
    let norm = normalize_remote_path(remote_dir);
    let trimmed = norm.trim_start_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.split_once('/') {
        Some((share, rest)) => Some((share.to_string(), rest.trim_matches('/').to_string())),
        None => Some((trimmed.to_string(), String::new())),
    }
}

/// 解碼 URI 百分比編碼（`%XX`）；無效十六進位序列原樣保留。
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 對 URI 區段做百分比編碼（供組裝 `gio mount` 網址使用）。
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn percent_encode_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_upper(byte >> 4));
            out.push(hex_upper(byte & 0x0f));
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn hex_upper(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'A' + (n - 10)) as char,
        _ => '0',
    }
}

impl SmbUrl {
    /// 解析 `smb://[domain;][user@]host[:port][/share[/subpath]]`。
    /// 不是 `smb://` 開頭或格式不合法時回傳 `None`。
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        let unquoted = if trimmed.len() >= 2
            && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
                || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
        {
            &trimmed[1..trimmed.len() - 1]
        } else {
            trimmed
        };
        if unquoted.len() < 6 || !unquoted[..6].eq_ignore_ascii_case("smb://") {
            return None;
        }
        let rest = &unquoted[6..];
        if rest.chars().any(|c| c.is_control()) {
            return None;
        }

        // 先切開 userinfo（可能含 DOMAIN\user@）與 host[:port]／路徑部分，
        // 讓 `smb://DOMAIN\user@host/share` 與 `smb://host\share` 都能正確解析。
        let first_slash = rest.find('/').unwrap_or(rest.len());
        let (userinfo, host_and_path) = match rest[..first_slash].rsplit_once('@') {
            Some((u, _)) => (Some(u), &rest[u.len() + 1..]),
            None => (None, rest),
        };
        let (hostport, raw_path) = match host_and_path.find(['/', '\\']) {
            Some(idx) => (&host_and_path[..idx], &host_and_path[idx + 1..]),
            None => (host_and_path, ""),
        };

        let (domain, username) = match userinfo {
            Some(u) if !u.is_empty() => {
                // 不鼓勵在網址塞密碼，若出現 user:pass 只取帳號前段避免密碼殘留顯示。
                let user_part = u.split(':').next().unwrap_or(u);
                let decoded = percent_decode(user_part);
                let (d, name) = split_smb_user_domain(&decoded);
                (
                    (!d.is_empty()).then_some(d),
                    (!name.is_empty()).then_some(name),
                )
            }
            _ => (None, None),
        };

        let (host, port) = parse_host_port(hostport)?;
        if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return None;
        }

        let path_norm = raw_path.replace('\\', "/");
        let mut segments: Vec<String> = Vec::new();
        for seg in path_norm.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            let decoded = percent_decode(seg);
            if decoded.is_empty()
                || decoded == "."
                || decoded.contains(['/', '\\', '\0'])
                || decoded.chars().any(|c| c.is_control())
            {
                return None;
            }
            if decoded == ".." {
                // 不可穿越分享根目錄之上。
                if segments.len() <= 1 {
                    return None;
                }
                segments.pop();
            } else {
                segments.push(decoded);
            }
        }

        let (share, subpath) = if segments.is_empty() {
            (None, String::new())
        } else {
            let share = segments.remove(0);
            (Some(share), segments.join("/"))
        };

        Some(Self {
            domain,
            username,
            host,
            port,
            share,
            subpath,
        })
    }

    /// 由既有的 SMB [`RemoteProfile`] 還原 [`SmbUrl`]（供連線管理員也套用原生優先策略）。
    pub fn from_profile(profile: &RemoteProfile) -> Option<Self> {
        if profile.protocol != RemoteProtocol::Smb {
            return None;
        }
        let host = profile.host.trim();
        if host.is_empty() || profile.port == 0 {
            return None;
        }
        let (d, u) = split_smb_user_domain(&profile.username);
        let (share, subpath) = match split_smb_remote_dir(&profile.remote_dir) {
            Some((s, sub)) => (Some(s), sub),
            None => (None, String::new()),
        };
        Some(Self {
            domain: (!d.is_empty()).then_some(d),
            username: (!u.is_empty()).then_some(u),
            host: host.to_string(),
            port: profile.port,
            share,
            subpath,
        })
    }

    /// 對應遠端面板的正規化 POSIX 路徑（`/` 或 `/share` 或 `/share/subpath`）。
    pub fn remote_dir(&self) -> String {
        match &self.share {
            None => "/".to_string(),
            Some(share) if self.subpath.is_empty() => format!("/{share}"),
            Some(share) => format!("/{share}/{}", self.subpath),
        }
    }

    /// 合併網域與使用者名稱（供 [`RemoteProfile::username`] 儲存）。
    pub fn combined_username(&self) -> String {
        match (&self.domain, &self.username) {
            (Some(d), Some(u)) => format!("{d}\\{u}"),
            (None, Some(u)) => u.clone(),
            _ => String::new(),
        }
    }

    /// 產生顯示用網址（不含密碼）。
    pub fn display_url(&self) -> String {
        let host_part = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let port_part = if self.port == DEFAULT_SMB_PORT {
            String::new()
        } else {
            format!(":{}", self.port)
        };
        let user_part = match (&self.domain, &self.username) {
            (Some(d), Some(u)) => format!("{d};{u}@"),
            (None, Some(u)) => format!("{u}@"),
            _ => String::new(),
        };
        format!(
            "smb://{user_part}{host_part}{port_part}{}",
            self.remote_dir()
        )
    }

    /// 轉換為 [`RemoteProfile`]（供內建純 Rust `smb2` 連線或預填登入對話框）。
    pub fn to_remote_profile(&self) -> RemoteProfile {
        let name = match &self.share {
            Some(share) => format!("{}/{}", self.host, share),
            None => self.host.clone(),
        };
        RemoteProfile {
            name,
            protocol: RemoteProtocol::Smb,
            host: self.host.clone(),
            port: self.port,
            username: self.combined_username(),
            remote_dir: self.remote_dir(),
            key_path: String::new(),
            accept_invalid_certs: false,
        }
    }
}

fn parse_host_port(hostport: &str) -> Option<(String, u16)> {
    if let Some(rest) = hostport.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        let tail = &rest[end + 1..];
        let port = if tail.is_empty() {
            DEFAULT_SMB_PORT
        } else {
            let p = tail.strip_prefix(':')?;
            p.parse::<u16>().ok().filter(|p| *p > 0)?
        };
        return Some((host.to_string(), port));
    }
    if let Some((h, p)) = hostport.rsplit_once(':') {
        let port = p.parse::<u16>().ok().filter(|p| *p > 0)?;
        Some((h.to_string(), port))
    } else {
        Some((hostport.to_string(), DEFAULT_SMB_PORT))
    }
}

/// 優先以平台原生方式解析／掛載 SMB 分享；若原生不可用或不適用則回傳
/// [`NativeSmbResult::Unavailable`]，讓呼叫端退回內建純 Rust `smb2`。
pub fn try_connect_native(
    url: &SmbUrl,
    credentials: Option<&RemoteCredentials>,
) -> NativeSmbResult {
    if url.share.is_none() {
        // 只輸入 `smb://host` 要列舉分享清單時，交由內建 `smb2` 處理。
        return NativeSmbResult::Unavailable;
    }
    platform_native::try_connect_native(url, credentials)
}

// ── Linux `/proc/mounts` 與 GVFS 掛載目錄解析（跨平台單元測試共用） ──────────

/// Linux `/proc/mounts` 中偵測到的網路磁碟掛載紀錄。
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProcNetMount {
    /// 掛載來源（例如 `//192.168.1.10/docs`）。
    pub source: String,
    /// 本機掛載點路徑。
    pub mount_point: PathBuf,
    /// 檔案系統類型（例如 `cifs`、`smb3`）。
    pub fs_type: String,
    /// 掛載選項字串（逗號分隔）。
    pub options: String,
}

/// 解析 `/proc/mounts` 中的八進位跳脫字元（例如 `\040` -> 空白、`\011` -> Tab）。
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn unescape_proc_mount_field(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(|b| matches!(b, b'0'..=b'7'))
        {
            let val =
                ((bytes[i + 1] - b'0') << 6) | ((bytes[i + 2] - b'0') << 3) | (bytes[i + 3] - b'0');
            out.push(val);
            i += 4;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 從 `/proc/mounts` 文字中萃取出 SMB/CIFS 網路磁碟掛載清單。
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn parse_proc_smb_mounts(content: &str) -> Vec<ProcNetMount> {
    let mut out = Vec::new();
    for line in content.lines() {
        let mut fields = line.split_ascii_whitespace();
        let (Some(src), Some(target), Some(fs_type), Some(opts)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if !matches!(fs_type, "cifs" | "smb3") {
            continue;
        }
        out.push(ProcNetMount {
            source: unescape_proc_mount_field(src),
            mount_point: PathBuf::from(unescape_proc_mount_field(target)),
            fs_type: fs_type.to_string(),
            options: opts.to_string(),
        });
    }
    out
}

/// 判斷 `/proc/mounts` 裡的 `cifs`/`smb3` 掛載是否對應指定的 [`SmbUrl`]。
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn proc_mount_matches_url(mount: &ProcNetMount, url: &SmbUrl) -> bool {
    let Some(target_share) = url.share.as_deref() else {
        return false;
    };
    let normalized = mount.source.replace('\\', "/");
    let Some(rest) = normalized.strip_prefix("//") else {
        return false;
    };
    let rest = rest.trim_end_matches('/');
    let Some((host, share_part)) = rest.split_once('/') else {
        return false;
    };
    let share = share_part.split('/').next().unwrap_or("");
    if !host.eq_ignore_ascii_case(&url.host) || !share.eq_ignore_ascii_case(target_share) {
        return false;
    }
    let mount_port = mount
        .options
        .split(',')
        .find_map(|opt| opt.strip_prefix("port="))
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(DEFAULT_SMB_PORT);
    mount_port == url.port
}

/// GVFS 目錄名稱（例如 `smb-share:server=192.168.1.10,share=docs`）的解析結果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GvfsSmbDir {
    pub server: String,
    pub share: String,
    #[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
    pub port: u16,
    #[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
    pub user: Option<String>,
    #[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
    pub domain: Option<String>,
}

/// 解析 GVFS FUSE 目錄下的 SMB 掛載資料夾名稱。
pub(crate) fn parse_gvfs_smb_dirname(name: &str) -> Option<GvfsSmbDir> {
    let params = name.strip_prefix("smb-share:")?;
    let mut server = None;
    let mut share = None;
    let mut port = DEFAULT_SMB_PORT;
    let mut user = None;
    let mut domain = None;
    for pair in params.split(',') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let decoded = percent_decode(v);
        match k {
            "server" => server = Some(decoded),
            "share" => share = Some(decoded),
            "port" => {
                if let Ok(p) = decoded.parse::<u16>()
                    && p > 0
                {
                    port = p;
                }
            }
            "user" => user = Some(decoded),
            "domain" => domain = Some(decoded),
            _ => {}
        }
    }
    Some(GvfsSmbDir {
        server: server?,
        share: share?,
        port,
        user,
        domain,
    })
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn gvfs_dir_matches_url(entry: &GvfsSmbDir, url: &SmbUrl) -> bool {
    let Some(share) = url.share.as_deref() else {
        return false;
    };
    if !entry.server.eq_ignore_ascii_case(&url.host)
        || !entry.share.eq_ignore_ascii_case(share)
        || entry.port != url.port
    {
        return false;
    }
    if let Some(wanted_user) = url.username.as_deref()
        && let Some(mounted_user) = entry.user.as_deref()
        && !mounted_user.eq_ignore_ascii_case(wanted_user)
    {
        return false;
    }
    true
}

/// 把 `subpath` 串接到掛載根目錄下，回傳實際路徑。
#[cfg_attr(
    not(any(target_os = "linux", target_os = "macos", test)),
    allow(dead_code)
)]
pub(crate) fn join_subpath(mount_root: &Path, subpath: &str) -> PathBuf {
    let mut path = mount_root.to_path_buf();
    for seg in subpath.split('/').filter(|s| !s.is_empty()) {
        path.push(seg);
    }
    path
}

/// 依 Windows 原生 UNC 規則組裝 `\\host\share[\subpath]`。
/// 僅在標準 445 埠、已指定分享且未指定帳號／網域時回傳 `Some`，
/// 其餘情境退回內建純 Rust `smb2` 以免沿用目前 Windows 工作階段憑證。
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn build_windows_unc_path(url: &SmbUrl) -> Option<PathBuf> {
    if url.port != DEFAULT_SMB_PORT || url.username.is_some() || url.domain.is_some() {
        return None;
    }
    let share = url.share.as_deref()?;
    let mut unc = format!(r"\\{}\{}", url.host, share);
    for seg in url.subpath.split('/').filter(|s| !s.is_empty()) {
        unc.push('\\');
        unc.push_str(seg);
    }
    Some(PathBuf::from(unc))
}

// ── 平台原生掛載實作 ────────────────────────────────────────────────────────

#[cfg(target_os = "linux")]
mod platform_native {
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{
        DEFAULT_SMB_PORT, NativeSmbResult, SmbUrl, gvfs_dir_matches_url, join_subpath,
        parse_gvfs_smb_dirname, parse_proc_smb_mounts, percent_encode_segment,
        proc_mount_matches_url,
    };
    use crate::core::remote::RemoteCredentials;

    const GIO_TIMEOUT: Duration = Duration::from_secs(15);

    /// 取得目前使用者的 GVFS FUSE 根目錄（通常為 `/run/user/<uid>/gvfs`）。
    pub(crate) fn gvfs_root_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            return PathBuf::from(dir).join("gvfs");
        }
        let uid = unsafe { libc::getuid() };
        PathBuf::from(format!("/run/user/{uid}/gvfs"))
    }

    fn find_existing_mount(url: &SmbUrl) -> Option<PathBuf> {
        if let Ok(content) = std::fs::read_to_string("/proc/mounts") {
            for mount in parse_proc_smb_mounts(&content) {
                if proc_mount_matches_url(&mount, url) {
                    let candidate = join_subpath(&mount.mount_point, &url.subpath);
                    if candidate.is_dir() {
                        return Some(candidate);
                    }
                }
            }
        }
        let gvfs_root = gvfs_root_dir();
        if let Ok(entries) = std::fs::read_dir(&gvfs_root) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if let Some(parsed) = parse_gvfs_smb_dirname(&name_str)
                    && gvfs_dir_matches_url(&parsed, url)
                {
                    let candidate = join_subpath(&entry.path(), &url.subpath);
                    if candidate.is_dir() {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    }

    fn build_gio_share_uri(url: &SmbUrl) -> Option<String> {
        let share = url.share.as_deref()?;
        let host_part = if url.host.contains(':') && !url.host.starts_with('[') {
            format!("[{}]", url.host)
        } else {
            url.host.clone()
        };
        let port_part = if url.port == DEFAULT_SMB_PORT {
            String::new()
        } else {
            format!(":{}", url.port)
        };
        let user_part = match (&url.domain, &url.username) {
            (Some(d), Some(u)) => format!(
                "{};{}@",
                percent_encode_segment(d),
                percent_encode_segment(u)
            ),
            (None, Some(u)) => format!("{}@", percent_encode_segment(u)),
            _ => String::new(),
        };
        Some(format!(
            "smb://{user_part}{host_part}{port_part}/{}",
            percent_encode_segment(share)
        ))
    }

    fn build_gio_full_uri(url: &SmbUrl) -> Option<String> {
        let mut uri = build_gio_share_uri(url)?;
        for seg in url.subpath.split('/').filter(|s| !s.is_empty()) {
            uri.push('/');
            uri.push_str(&percent_encode_segment(seg));
        }
        Some(uri)
    }

    /// 執行 `gio` 子行程並在逾時後強制終止，回傳 `(exit_code, stdout, stderr)`。
    fn run_gio_with_stdin(
        args: &[&str],
        stdin_payload: Option<&str>,
    ) -> Result<(Option<i32>, String, String), std::io::Error> {
        let mut cmd = Command::new("gio");
        cmd.args(args)
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if stdin_payload.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        let mut child = cmd.spawn()?;
        if let Some(payload) = stdin_payload
            && let Some(mut stdin) = child.stdin.take()
        {
            let _ = stdin.write_all(payload.as_bytes());
        }

        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let out_handle = std::thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut r) = stdout_pipe.take() {
                let _ = r.read_to_string(&mut buf);
            }
            buf
        });
        let err_handle = std::thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut r) = stderr_pipe.take() {
                let _ = r.read_to_string(&mut buf);
            }
            buf
        });

        let deadline = Instant::now() + GIO_TIMEOUT;
        let status = loop {
            match child.try_wait()? {
                Some(status) => break Some(status),
                None if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                None => std::thread::sleep(Duration::from_millis(30)),
            }
        };
        let stdout = out_handle.join().unwrap_or_default();
        let stderr = err_handle.join().unwrap_or_default();
        Ok((status.and_then(|s| s.code()), stdout, stderr))
    }

    fn resolve_gio_local_path(url: &SmbUrl) -> Option<PathBuf> {
        if let Some(full_uri) = build_gio_full_uri(url)
            && let Ok((Some(0), stdout, _)) =
                run_gio_with_stdin(&["info", "-a", "standard::type", &full_uri], None)
        {
            for line in stdout.lines() {
                if let Some(rest) = line.trim_start().strip_prefix("local path:") {
                    let p = PathBuf::from(rest.trim());
                    if p.is_dir() {
                        return Some(p);
                    }
                }
            }
        }
        find_existing_mount(url)
    }

    fn looks_unsupported(text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        lower.contains("operation not supported")
            || lower.contains("volume doesn't implement mount")
            || lower.contains("doesn't support mounting")
            || lower.contains("not supported")
            || lower.contains("cannot autolaunch d-bus")
            || lower.contains("d-bus")
    }

    fn looks_already_mounted(text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        lower.contains("already mounted")
    }

    fn looks_auth_issue(stdout: &str, stderr: &str) -> bool {
        let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
        combined.contains("password:")
            || combined.contains("authentication")
            || combined.contains("permission denied")
            || combined.contains("access denied")
            || combined.contains("logon failure")
            || combined.contains("invalid argument")
            || combined.contains("enter password")
            || combined.contains("user [")
            || combined.contains("domain [")
    }

    fn clean_gio_error(stderr: &str) -> String {
        let first = stderr
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("Authentication required.");
        first
            .strip_prefix("gio:")
            .map(str::trim)
            .unwrap_or(first)
            .to_string()
    }

    pub fn try_connect_native(
        url: &SmbUrl,
        credentials: Option<&RemoteCredentials>,
    ) -> NativeSmbResult {
        if let Some(path) = find_existing_mount(url) {
            return NativeSmbResult::Mounted(path);
        }
        // 單元測試不呼叫真實的系統 `gio mount`。
        if cfg!(test) {
            return NativeSmbResult::Unavailable;
        }
        let Some(share_uri) = build_gio_share_uri(url) else {
            return NativeSmbResult::Unavailable;
        };

        // 沒有 `gvfsd-fuse` 掛載點時，`gio mount` 無法提供本機 POSIX 目錄，退回內建 `smb2`。
        let gvfs_root = gvfs_root_dir();
        if !Path::new(&gvfs_root).is_dir() {
            return NativeSmbResult::Unavailable;
        }

        match credentials {
            None => {
                // 先試不互動掛載（可沿用系統鑰匙圈憑證）。
                let first = match run_gio_with_stdin(&["mount", &share_uri], None) {
                    Ok(res) => res,
                    Err(_) => return NativeSmbResult::Unavailable,
                };
                if first.0 == Some(0) || looks_already_mounted(&first.2) {
                    return resolve_gio_local_path(url)
                        .map(NativeSmbResult::Mounted)
                        .unwrap_or(NativeSmbResult::Unavailable);
                }
                if looks_unsupported(&first.2) {
                    return NativeSmbResult::Unavailable;
                }
                // 未指定帳號時再嘗試匿名掛載（`gio mount -a`）。
                if url.username.is_none()
                    && let Ok((code, out, err)) =
                        run_gio_with_stdin(&["mount", "-a", &share_uri], None)
                {
                    if code == Some(0) || looks_already_mounted(&err) {
                        return resolve_gio_local_path(url)
                            .map(NativeSmbResult::Mounted)
                            .unwrap_or(NativeSmbResult::Unavailable);
                    }
                    if looks_unsupported(&err) {
                        return NativeSmbResult::Unavailable;
                    }
                    if looks_auth_issue(&out, &err) {
                        return NativeSmbResult::AuthRequired(clean_gio_error(&err));
                    }
                }
                if looks_auth_issue(&first.1, &first.2) {
                    NativeSmbResult::AuthRequired(clean_gio_error(&first.2))
                } else {
                    NativeSmbResult::Unavailable
                }
            }
            Some(creds) => {
                let res = if url.username.is_none() && creds.password.is_empty() {
                    run_gio_with_stdin(&["mount", "-a", &share_uri], None)
                } else {
                    // URI 已帶入 user（與選填 domain）時，`gio mount` 依序提示未提供的欄位：
                    // - 有 domain+user：只問 Password
                    // - 有 user 無 domain：問 Domain（空白沿用預設）與 Password
                    // - 無 user 有 password：問 User、Domain、Password
                    let payload = match (&url.domain, &url.username) {
                        (Some(_), Some(_)) => format!("{}\n", creds.password),
                        (None, Some(_)) => format!("\n{}\n", creds.password),
                        _ => format!("\n\n{}\n", creds.password),
                    };
                    run_gio_with_stdin(&["mount", &share_uri], Some(&payload))
                };
                let Ok((code, out, err)) = res else {
                    return NativeSmbResult::Unavailable;
                };
                if code == Some(0) || looks_already_mounted(&err) {
                    return resolve_gio_local_path(url)
                        .map(NativeSmbResult::Mounted)
                        .unwrap_or(NativeSmbResult::Unavailable);
                }
                if looks_unsupported(&err) {
                    return NativeSmbResult::Unavailable;
                }
                if looks_auth_issue(&out, &err) {
                    NativeSmbResult::AuthFailed(clean_gio_error(&err))
                } else {
                    NativeSmbResult::Unavailable
                }
            }
        }
    }
}

#[cfg(windows)]
mod platform_native {
    use super::{NativeSmbResult, SmbUrl, build_windows_unc_path};
    use crate::core::remote::RemoteCredentials;

    pub fn try_connect_native(
        url: &SmbUrl,
        credentials: Option<&RemoteCredentials>,
    ) -> NativeSmbResult {
        if cfg!(test) {
            return NativeSmbResult::Unavailable;
        }
        // Windows 原生 UNC 僅支援標準 445 埠，且帶入自訂帳號／網域或密碼時改交給內建 `smb2`，
        // 避免忽略使用者指定帳號或改動整個 Windows 工作階段的全域網路憑證快取。
        if credentials.is_some_and(|c| !c.password.is_empty()) {
            return NativeSmbResult::Unavailable;
        }
        let Some(path) = build_windows_unc_path(url) else {
            return NativeSmbResult::Unavailable;
        };
        if path.is_dir() {
            NativeSmbResult::Mounted(path)
        } else {
            NativeSmbResult::Unavailable
        }
    }
}

#[cfg(target_os = "macos")]
mod platform_native {
    use std::path::Path;
    use std::process::Command;

    use super::{DEFAULT_SMB_PORT, NativeSmbResult, SmbUrl, join_subpath};
    use crate::core::remote::RemoteCredentials;

    pub fn try_connect_native(
        url: &SmbUrl,
        _credentials: Option<&RemoteCredentials>,
    ) -> NativeSmbResult {
        if cfg!(test) || url.port != DEFAULT_SMB_PORT {
            return NativeSmbResult::Unavailable;
        }
        let Some(share) = url.share.as_deref() else {
            return NativeSmbResult::Unavailable;
        };
        let Ok(output) = Command::new("mount").output() else {
            return NativeSmbResult::Unavailable;
        };
        if !output.status.success() {
            return NativeSmbResult::Unavailable;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            // 格式：`//user@host/share on /Volumes/share (smbfs, ...)`
            let Some((src, rest)) = line.split_once(" on ") else {
                continue;
            };
            let Some((mount_point, opts)) = rest.rsplit_once(" (") else {
                continue;
            };
            if !opts.contains("smbfs") {
                continue;
            }
            let Some(after_slashes) = src.strip_prefix("//") else {
                continue;
            };
            let host_and_share = match after_slashes.rsplit_once('@') {
                Some((_, h)) => h,
                None => after_slashes,
            };
            let Some((host, mounted_share)) = host_and_share.split_once('/') else {
                continue;
            };
            if host.eq_ignore_ascii_case(&url.host) && mounted_share.eq_ignore_ascii_case(share) {
                let candidate = join_subpath(Path::new(mount_point), &url.subpath);
                if candidate.is_dir() {
                    return NativeSmbResult::Mounted(candidate);
                }
            }
        }
        NativeSmbResult::Unavailable
    }
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod platform_native {
    use super::{NativeSmbResult, SmbUrl};
    use crate::core::remote::RemoteCredentials;

    pub fn try_connect_native(
        _url: &SmbUrl,
        _credentials: Option<&RemoteCredentials>,
    ) -> NativeSmbResult {
        NativeSmbResult::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_smb_urls() {
        let u = SmbUrl::parse("smb://192.168.1.10/docs/projects").unwrap();
        assert_eq!(u.host, "192.168.1.10");
        assert_eq!(u.port, 445);
        assert_eq!(u.username, None);
        assert_eq!(u.domain, None);
        assert_eq!(u.share.as_deref(), Some("docs"));
        assert_eq!(u.subpath, "projects");
        assert_eq!(u.remote_dir(), "/docs/projects");
        assert_eq!(u.display_url(), "smb://192.168.1.10/docs/projects");
    }

    #[test]
    fn parses_smb_url_with_domain_user_port_and_spaces() {
        let u = SmbUrl::parse("SMB://WORKGROUP;alice@nas.local:1445/My%20Share/a%20b/").unwrap();
        assert_eq!(u.domain.as_deref(), Some("WORKGROUP"));
        assert_eq!(u.username.as_deref(), Some("alice"));
        assert_eq!(u.host, "nas.local");
        assert_eq!(u.port, 1445);
        assert_eq!(u.share.as_deref(), Some("My Share"));
        assert_eq!(u.subpath, "a b");
        assert_eq!(u.combined_username(), r"WORKGROUP\alice");
        assert_eq!(u.remote_dir(), "/My Share/a b");
    }

    #[test]
    fn parses_smb_root_without_share_and_ipv6() {
        let u = SmbUrl::parse("smb://[::1]:4450").unwrap();
        assert_eq!(u.host, "::1");
        assert_eq!(u.port, 4450);
        assert_eq!(u.share, None);
        assert_eq!(u.remote_dir(), "/");
        assert_eq!(u.display_url(), "smb://[::1]:4450/");
    }

    #[test]
    fn rejects_non_smb_or_traversal_urls() {
        assert!(SmbUrl::parse("/home/user").is_none());
        assert!(SmbUrl::parse("smb://").is_none());
        assert!(SmbUrl::parse("smb://host:0/share").is_none());
        assert!(SmbUrl::parse("smb://host/share/..").is_none());
        assert!(SmbUrl::parse("smb://host/share/%2e%2e").is_none());
        assert!(SmbUrl::parse("smb://host/share/a%2fb").is_none());
    }

    #[test]
    fn parses_proc_mounts_and_matches_url() {
        let content = "\
/dev/nvme0n1p2 / ext4 rw,relatime 0 0
//192.168.1.10/My\\040Share /mnt/my\\040share cifs rw,relatime,vers=3.1.1,port=445 0 0
//10.0.0.5/backup /srv/backup smb3 rw,port=1445 0 0
";
        let mounts = parse_proc_smb_mounts(content);
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0].source, "//192.168.1.10/My Share");
        assert_eq!(mounts[0].mount_point, PathBuf::from("/mnt/my share"));

        let u1 = SmbUrl::parse("smb://192.168.1.10/My%20Share/sub").unwrap();
        assert!(proc_mount_matches_url(&mounts[0], &u1));
        assert!(!proc_mount_matches_url(&mounts[1], &u1));

        let u2 = SmbUrl::parse("smb://10.0.0.5:1445/backup").unwrap();
        assert!(proc_mount_matches_url(&mounts[1], &u2));

        let wrong_port = SmbUrl::parse("smb://10.0.0.5/backup").unwrap();
        assert!(!proc_mount_matches_url(&mounts[1], &wrong_port));
    }

    #[test]
    fn parses_gvfs_smb_dirname_and_matches_url() {
        let parsed = parse_gvfs_smb_dirname(
            "smb-share:domain=WORKGROUP,server=192.168.1.10,share=My%20Docs,user=alice",
        )
        .unwrap();
        assert_eq!(parsed.server, "192.168.1.10");
        assert_eq!(parsed.share, "My Docs");
        assert_eq!(parsed.port, 445);
        assert_eq!(parsed.user.as_deref(), Some("alice"));
        assert_eq!(parsed.domain.as_deref(), Some("WORKGROUP"));

        let matching = SmbUrl::parse("smb://alice@192.168.1.10/My%20Docs/2026").unwrap();
        assert!(gvfs_dir_matches_url(&parsed, &matching));

        let other_user = SmbUrl::parse("smb://bob@192.168.1.10/My%20Docs").unwrap();
        assert!(!gvfs_dir_matches_url(&parsed, &other_user));

        assert!(parse_gvfs_smb_dirname("sftp:host=example.com").is_none());
    }

    #[test]
    fn split_smb_user_domain_handles_separators() {
        assert_eq!(
            split_smb_user_domain(r"CORP\alice"),
            ("CORP".to_string(), "alice".to_string())
        );
        assert_eq!(
            split_smb_user_domain("CORP;bob"),
            ("CORP".to_string(), "bob".to_string())
        );
        assert_eq!(
            split_smb_user_domain("charlie"),
            (String::new(), "charlie".to_string())
        );
        assert_eq!(split_smb_user_domain("  "), (String::new(), String::new()));
    }

    #[test]
    fn percent_encode_segment_encodes_spaces_and_unicode() {
        assert_eq!(percent_encode_segment("My Share"), "My%20Share");
        assert_eq!(percent_encode_segment("a-b_c.d~1"), "a-b_c.d~1");
        assert_eq!(percent_encode_segment("檔案"), "%E6%AA%94%E6%A1%88");
        assert_eq!(
            percent_decode(&percent_encode_segment("a/b %?#")),
            "a/b %?#"
        );
    }

    #[test]
    fn join_subpath_appends_non_empty_segments() {
        let root = Path::new("/mnt/share");
        assert_eq!(join_subpath(root, ""), PathBuf::from("/mnt/share"));
        assert_eq!(
            join_subpath(root, "projects//2026/"),
            Path::new("/mnt/share").join("projects").join("2026")
        );
    }

    #[test]
    fn windows_unc_path_builds_for_default_port_and_skips_custom_credentials() {
        let basic = SmbUrl::parse("smb://192.168.1.10/My%20Share/a%20b/c").unwrap();
        assert_eq!(
            build_windows_unc_path(&basic),
            Some(PathBuf::from(r"\\192.168.1.10\My Share\a b\c"))
        );

        let share_only = SmbUrl::parse("smb://nas.local/docs").unwrap();
        assert_eq!(
            build_windows_unc_path(&share_only),
            Some(PathBuf::from(r"\\nas.local\docs"))
        );

        // 非標準埠、無分享名稱、或指定帳號／網域時一律退回純 Rust smb2。
        let custom_port = SmbUrl::parse("smb://192.168.1.10:1445/docs").unwrap();
        assert_eq!(build_windows_unc_path(&custom_port), None);

        let no_share = SmbUrl::parse("smb://192.168.1.10").unwrap();
        assert_eq!(build_windows_unc_path(&no_share), None);

        let with_user = SmbUrl::parse("smb://alice@192.168.1.10/docs").unwrap();
        assert_eq!(build_windows_unc_path(&with_user), None);

        let with_domain = SmbUrl::parse("smb://WORKGROUP;alice@192.168.1.10/docs").unwrap();
        assert_eq!(build_windows_unc_path(&with_domain), None);
    }
}
