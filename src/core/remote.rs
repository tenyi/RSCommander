//! 遠端連線核心（FTP / FTPS / SFTP / SMB）。
//!
//! 封裝 `suppaftp`（FTP 與 Explicit FTPS，使用 `rustls` + `aws-lc-rs`）、
//! `russh` + `russh-sftp`（SSH SFTP，支援密碼與私鑰認證）與純 Rust `smb2`
//! （SMB2/SMB3 檔案分享，支援 NTLM、訪客／匿名登入與分享列舉），對上層面板與
//! 背景作業佇列提供一致的目錄瀏覽、建立資料夾、改名、遞迴刪除、檔案前綴
//! 檢視與串流上傳／下載介面。
//!
//! 安全原則：
//! - 密碼與私鑰口令僅存於記憶體 [`RemoteCredentials`]，絕不寫入設定檔，
//!   且自訂 `Debug` 遮蔽內容避免誤洩至日誌。
//! - SFTP 主機金鑰以 `~/.ssh/known_hosts` 核對：未知主機須由使用者確認指紋
//!   （[`UnknownHostKey`]），金鑰與紀錄不符則一律拒絕，且都在送出密碼之前。
//! - 所有遠端檔名區段在組裝本機或遠端路徑前均驗證不含 `/`、`\`、`\0`、
//!   `..` 與 CR/LF，防止路徑穿越與 FTP 指令注入。

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use russh::keys::known_hosts::{known_host_keys_path, learn_known_hosts_path};
use russh::keys::{
    HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate, load_secret_key,
};
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, FileType as SftpFileType, OpenFlags, StatusCode};
use sha2::{Digest, Sha256};
use suppaftp::list::File as FtpListFile;
use suppaftp::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use suppaftp::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use suppaftp::rustls::{self, ClientConfig, DigitallySignedStruct, SignatureScheme};
use suppaftp::types::FileType as FtpTransferType;
use suppaftp::{FtpError, RustlsConnector, RustlsFtpStream};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use super::entry::{
    EntryKind, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_REPARSE_POINT, FileEntry,
};
use super::ops::{ConflictPolicy, JobProgress, OpError, OpReport};

/// TCP / SSH 連線逾時上限。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// 資料讀寫逾時上限。
const IO_TIMEOUT: Duration = Duration::from_secs(30);
/// 串流上傳／下載每塊大小（64 KiB），與本機檔案作業一致以便即時暫停與取消。
const STREAM_BUF_SIZE: usize = 64 * 1024;
/// 單次遠端遞迴操作最大目錄深度，避免符號連結迴圈造成無限遞迴。
const MAX_RECURSION_DEPTH: usize = 64;

/// 支援的遠端傳輸協定。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RemoteProtocol {
    #[default]
    Sftp,
    Ftps,
    Ftp,
    Smb,
}

impl RemoteProtocol {
    /// 所有支援的協定清單（依 UI 下拉選單順序）。
    pub const ALL: [RemoteProtocol; 4] = [
        RemoteProtocol::Sftp,
        RemoteProtocol::Ftps,
        RemoteProtocol::Ftp,
        RemoteProtocol::Smb,
    ];

    /// 供 `rscommander.ini` 儲存的穩定代碼。
    pub fn code(self) -> &'static str {
        match self {
            RemoteProtocol::Sftp => "sftp",
            RemoteProtocol::Ftps => "ftps",
            RemoteProtocol::Ftp => "ftp",
            RemoteProtocol::Smb => "smb",
        }
    }

    /// 由設定檔代碼還原協定，未知值退回 SFTP。
    pub fn from_code(code: &str) -> RemoteProtocol {
        match code.trim().to_ascii_lowercase().as_str() {
            "ftp" => RemoteProtocol::Ftp,
            "ftps" => RemoteProtocol::Ftps,
            "smb" => RemoteProtocol::Smb,
            _ => RemoteProtocol::Sftp,
        }
    }

    /// 供 UI 顯示的簡短協定名稱（純 ASCII）。
    pub fn label(self) -> &'static str {
        match self {
            RemoteProtocol::Sftp => "SFTP",
            RemoteProtocol::Ftps => "FTPS",
            RemoteProtocol::Ftp => "FTP",
            RemoteProtocol::Smb => "SMB",
        }
    }

    /// 網址前綴（純 ASCII）。
    pub fn scheme(self) -> &'static str {
        self.code()
    }

    /// 協定預設連接埠。
    pub fn default_port(self) -> u16 {
        match self {
            RemoteProtocol::Sftp => 22,
            RemoteProtocol::Ftps | RemoteProtocol::Ftp => 21,
            RemoteProtocol::Smb => 445,
        }
    }
}

/// 可持久化儲存於 `rscommander.ini` 的遠端連線設定（不含密碼）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteProfile {
    /// 使用者自訂連線名稱（例如 `Prod Server`）。
    pub name: String,
    /// 傳輸協定（SFTP / FTPS / FTP）。
    pub protocol: RemoteProtocol,
    /// 遠端主機名稱或 IP。
    pub host: String,
    /// 連接埠（預設隨協定帶入 22 或 21）。
    pub port: u16,
    /// 登入帳號（FTP 留空將以 `anonymous` 登入）。
    pub username: String,
    /// 登入後自動切換的初始遠端目錄（留空使用伺服器預設目錄）。
    pub remote_dir: String,
    /// SFTP 私鑰檔路徑（選填；留空時改用密碼登入）。
    pub key_path: String,
    /// FTPS 是否允許自簽或未受信憑證（預設 `false`）。
    pub accept_invalid_certs: bool,
}

impl Default for RemoteProfile {
    fn default() -> Self {
        Self {
            name: String::new(),
            protocol: RemoteProtocol::Sftp,
            host: String::new(),
            port: RemoteProtocol::Sftp.default_port(),
            username: String::new(),
            remote_dir: String::new(),
            key_path: String::new(),
            accept_invalid_certs: false,
        }
    }
}

impl RemoteProfile {
    /// 驗證連線設定欄位是否完整且不含控制字元。
    pub fn validate(&self) -> io::Result<()> {
        let host = self.host.trim();
        if host.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("Host name cannot be empty."),
            ));
        }
        if host.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("Host name contains invalid characters."),
            ));
        }
        if self.port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("Port must be between 1 and 65535."),
            ));
        }
        if self.protocol == RemoteProtocol::Sftp && self.username.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("SFTP requires a username."),
            ));
        }
        if self.username.chars().any(|c| c == '\r' || c == '\n') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("Username contains invalid characters."),
            ));
        }
        Ok(())
    }

    /// 顯示用名稱：優先使用自訂名稱，否則回退為 `host`。
    pub fn display_name(&self) -> String {
        let trimmed = self.name.trim();
        if !trimmed.is_empty() {
            trimmed.to_string()
        } else if !self.host.trim().is_empty() {
            self.host.trim().to_string()
        } else {
            "Remote".to_string()
        }
    }

    /// 產生不含目錄的連線前綴（例如 `sftp://alice@example.com`）。
    pub fn endpoint_label(&self) -> String {
        let host = self.host.trim();
        let host_part = if host.contains(':') && !host.starts_with('[') {
            format!("[{}]", host)
        } else {
            host.to_string()
        };
        let port_part = if self.port == self.protocol.default_port() {
            String::new()
        } else {
            format!(":{}", self.port)
        };
        let user = self.username.trim();
        if user.is_empty() {
            format!("{}://{}{}", self.protocol.scheme(), host_part, port_part)
        } else {
            format!(
                "{}://{}@{}{}",
                self.protocol.scheme(),
                user,
                host_part,
                port_part
            )
        }
    }
}

/// 僅存於記憶體的登入憑證（絕不寫入設定檔）。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RemoteCredentials {
    /// 帳號密碼，或 SFTP 私鑰保護口令。
    pub password: String,
}

impl fmt::Debug for RemoteCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteCredentials")
            .field("password", &"<redacted>")
            .finish()
    }
}

/// 完整遠端連線規格（設定檔 + 記憶體憑證），供主連線與背景傳輸 worker 共用。
#[derive(Clone, Debug)]
pub struct RemoteConnectionSpec {
    pub profile: RemoteProfile,
    pub credentials: RemoteCredentials,
}

/// 遠端面板上的單筆檔案或資料夾描述（用於下載與刪除操作）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteItem {
    /// 正規化後的遠端 POSIX 完整路徑（例如 `/pub/report.pdf`）。
    pub remote_path: String,
    /// 顯示名稱（不含路徑分隔字元）。
    pub name: String,
    /// 是否為資料夾。
    pub is_dir: bool,
    /// 已知檔案大小（位元組；資料夾為 0）。
    pub size: u64,
    /// 遠端修改時間；與大小一起判斷未完成的下載能否接續。
    pub modified: Option<SystemTime>,
}

/// 正規化遠端 POSIX 路徑：反斜線轉 `/`、收斂 `.` 與 `..`，保證以 `/` 開頭。
pub fn normalize_remote_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for segment in normalized.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            seg => parts.push(seg),
        }
    }
    if parts.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", parts.join("/"))
    }
}

/// 串接遠端目錄與子項目名稱並正規化。
pub fn join_remote_path(dir: &str, name: &str) -> String {
    let base = normalize_remote_path(dir);
    let clean = name.trim_start_matches(['/', '\\']);
    if clean.is_empty() {
        base
    } else if base == "/" {
        normalize_remote_path(&format!("/{}", clean))
    } else {
        normalize_remote_path(&format!("{}/{}", base, clean))
    }
}

/// 取得遠端路徑的上層目錄；若已在根目錄 `/` 則回傳 `None`。
pub fn parent_remote_path(path: &str) -> Option<String> {
    let norm = normalize_remote_path(path);
    if norm == "/" {
        return None;
    }
    match norm.rfind('/') {
        Some(0) | None => Some("/".to_string()),
        Some(idx) => Some(norm[..idx].to_string()),
    }
}

/// 取得遠端路徑的最後一段名稱。
pub fn remote_file_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or("")
}

/// 驗證單一遠端檔名或資料夾名稱，防止路徑穿越與指令注入。
pub fn validate_remote_segment(name: &str) -> io::Result<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Invalid remote item name."),
        ));
    }
    if trimmed.contains(['/', '\\', '\0', '\r', '\n']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Remote item name contains invalid characters."),
        ));
    }
    Ok(trimmed)
}

/// 格式化遠端面板顯示路徑（例如 `sftp://alice@host/var/www`）。
pub fn format_remote_url(profile: &RemoteProfile, remote_dir: &str) -> String {
    let norm = normalize_remote_path(remote_dir);
    format!("{}{}", profile.endpoint_label(), norm)
}

/// 將遠端目錄項目清單轉換為面板使用的 [`FileEntry`]，不補 `..`（由面板層統一補齊）。
fn build_remote_entry(
    parent_dir: &str,
    name: String,
    kind: EntryKind,
    size: u64,
    modified: Option<SystemTime>,
    readonly: bool,
    symlink_is_dir: bool,
) -> Option<FileEntry> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return None;
    }
    let full = join_remote_path(parent_dir, &name);
    let mut attributes = 0u32;
    if kind == EntryKind::Directory || (kind == EntryKind::Symlink && symlink_is_dir) {
        attributes |= FILE_ATTRIBUTE_DIRECTORY;
    }
    if kind == EntryKind::Symlink {
        attributes |= FILE_ATTRIBUTE_REPARSE_POINT;
    }
    if name.starts_with('.') {
        attributes |= FILE_ATTRIBUTE_HIDDEN;
    }
    if readonly {
        attributes |= FILE_ATTRIBUTE_READONLY;
    }
    let extension = if kind == EntryKind::Directory || symlink_is_dir {
        String::new()
    } else {
        Path::new(&name)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    Some(FileEntry {
        name,
        path: PathBuf::from(full),
        kind,
        size: if kind == EntryKind::Directory {
            0
        } else {
            size
        },
        modified,
        attributes,
        extension,
    })
}

/// 可接受自簽憑證的 TLS 憑證驗證器（僅於使用者明確勾選 `accept_invalid_certs` 時啟用）。
#[derive(Debug)]
struct AcceptAnyCertVerifier {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for AcceptAnyCertVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 建立 FTPS 專用的 `rustls::ClientConfig`。
fn build_ftps_tls_config(accept_invalid_certs: bool) -> io::Result<Arc<ClientConfig>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| io::Error::other(format!("TLS init failed: {}", e)))?;
    let cfg = if accept_invalid_certs {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyCertVerifier { provider }))
            .with_no_client_auth()
    } else {
        let root_store =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        builder
            .with_root_certificates(root_store)
            .with_no_client_auth()
    };
    Ok(Arc::new(cfg))
}

/// 將 `suppaftp::FtpError` 轉換為 `io::Error`。
fn map_ftp_err(err: FtpError) -> io::Error {
    match err {
        FtpError::ConnectionError(io_err) => io_err,
        // 5xx 是伺服器明確拒絕；552 是空間不足，不算拒絕。
        FtpError::UnexpectedResponse(ref response)
            if (500..600).contains(&response.status.code()) && response.status.code() != 552 =>
        {
            io::Error::new(io::ErrorKind::PermissionDenied, err.to_string())
        }
        other => io::Error::other(other.to_string()),
    }
}

/// 將 `russh_sftp` 的錯誤轉換為 `io::Error`，區分伺服器拒絕與連線問題。
fn map_sftp_err(err: SftpError) -> io::Error {
    let kind = match &err {
        SftpError::Status(status)
            if matches!(
                status.status_code,
                StatusCode::PermissionDenied | StatusCode::OpUnsupported
            ) =>
        {
            io::ErrorKind::PermissionDenied
        }
        SftpError::IO(_) => io::ErrorKind::ConnectionAborted,
        SftpError::Timeout => io::ErrorKind::TimedOut,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, err.to_string())
}

/// 遠端檔案的權限與擁有者，用來在取代檔案後還原。
#[derive(Clone, Copy)]
struct RemoteAttributes {
    mode: u32,
    /// 只有 SFTP 提供。
    owner: Option<(u32, u32)>,
}

/// 上傳單一檔案失敗的原因。
enum UploadError {
    /// 伺服器不接受建立檔案，尚未寫入任何內容。
    Refused(io::Error),
    Failed(OpError),
}

impl From<OpError> for UploadError {
    fn from(err: OpError) -> Self {
        UploadError::Failed(err)
    }
}

impl From<io::Error> for UploadError {
    fn from(err: io::Error) -> Self {
        UploadError::Failed(OpError::Io(err))
    }
}

impl UploadError {
    fn from_open(err: io::Error) -> Self {
        if err.kind() == io::ErrorKind::PermissionDenied {
            UploadError::Refused(err)
        } else {
            err.into()
        }
    }

    fn into_op(self) -> OpError {
        match self {
            UploadError::Refused(err) => OpError::Io(err),
            UploadError::Failed(err) => err,
        }
    }
}

/// 解析主機位址為 `SocketAddr` 列表，方便套用連線逾時。
fn resolve_socket_addrs(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs()?.collect();
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            format!("Could not resolve {}:{}", host, port),
        ));
    }
    Ok(addrs)
}

/// 具逾時保護的 FTP / FTPS 連線後端。
struct FtpBackend {
    stream: RustlsFtpStream,
}

impl FtpBackend {
    fn connect(spec: &RemoteConnectionSpec) -> io::Result<(Self, String)> {
        let profile = &spec.profile;
        profile.validate()?;
        let host = profile.host.trim();
        let addrs = resolve_socket_addrs(host, profile.port)?;
        let mut last_err = None;
        let mut connected = None;
        for addr in addrs {
            match RustlsFtpStream::connect_timeout(addr, CONNECT_TIMEOUT) {
                Ok(stream) => {
                    connected = Some(stream);
                    break;
                }
                Err(err) => last_err = Some(err),
            }
        }
        let mut stream = match connected {
            Some(s) => s,
            None => {
                return Err(map_ftp_err(last_err.unwrap_or_else(|| {
                    FtpError::ConnectionError(io::Error::new(
                        io::ErrorKind::NotConnected,
                        "Connection failed",
                    ))
                })));
            }
        };
        let _ = stream.get_ref().set_read_timeout(Some(IO_TIMEOUT));
        let _ = stream.get_ref().set_write_timeout(Some(IO_TIMEOUT));

        if profile.protocol == RemoteProtocol::Ftps {
            let tls_cfg = build_ftps_tls_config(profile.accept_invalid_certs)?;
            stream = stream
                .into_secure(RustlsConnector::from(tls_cfg), host)
                .map_err(map_ftp_err)?;
        }

        let user = if profile.username.trim().is_empty() {
            "anonymous"
        } else {
            profile.username.trim()
        };
        let pass = if profile.username.trim().is_empty() && spec.credentials.password.is_empty() {
            "anonymous@localhost"
        } else {
            spec.credentials.password.as_str()
        };
        stream.login(user, pass).map_err(map_ftp_err)?;
        let _ = stream.transfer_type(FtpTransferType::Binary);

        let initial_dir = if !profile.remote_dir.trim().is_empty() {
            let target = normalize_remote_path(profile.remote_dir.trim());
            stream.cwd(&target).map_err(map_ftp_err)?;
            target
        } else {
            stream
                .pwd()
                .map(|p| normalize_remote_path(&p))
                .unwrap_or_else(|_| "/".to_string())
        };

        Ok((Self { stream }, initial_dir))
    }

    fn list_dir(&mut self, remote_dir: &str) -> io::Result<Vec<FileEntry>> {
        let dir = normalize_remote_path(remote_dir);
        self.stream.cwd(&dir).map_err(map_ftp_err)?;
        let lines = self.stream.list(None).map_err(map_ftp_err)?;
        let mut out = Vec::with_capacity(lines.len());
        for line in lines {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("total ") {
                continue;
            }
            let Ok(parsed) = FtpListFile::try_from(trimmed) else {
                continue;
            };
            let kind = if parsed.is_directory() {
                EntryKind::Directory
            } else if parsed.is_symlink() {
                EntryKind::Symlink
            } else {
                EntryKind::File
            };
            let readonly = !parsed.can_write(suppaftp::list::PosixPexQuery::Owner);
            if let Some(entry) = build_remote_entry(
                &dir,
                parsed.name().to_string(),
                kind,
                parsed.size() as u64,
                Some(parsed.modified()),
                readonly,
                false,
            ) {
                out.push(entry);
            }
        }
        Ok(out)
    }

    fn mkdir(&mut self, remote_dir: &str) -> io::Result<()> {
        let dir = normalize_remote_path(remote_dir);
        self.stream.mkdir(&dir).map_err(map_ftp_err)
    }

    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        let old_path = normalize_remote_path(from);
        let new_path = normalize_remote_path(to);
        self.stream
            .rename(&old_path, &new_path)
            .map_err(map_ftp_err)
    }

    fn remove_file(&mut self, remote_path: &str) -> io::Result<()> {
        let path = normalize_remote_path(remote_path);
        self.stream.rm(&path).map_err(map_ftp_err)
    }

    fn remove_dir(&mut self, remote_path: &str) -> io::Result<()> {
        let path = normalize_remote_path(remote_path);
        self.stream.rmdir(&path).map_err(map_ftp_err)
    }

    fn read_file_prefix(
        &mut self,
        remote_path: &str,
        max_bytes: usize,
    ) -> io::Result<(Vec<u8>, bool)> {
        let path = normalize_remote_path(remote_path);
        let _ = self.stream.transfer_type(FtpTransferType::Binary);
        let mut reader = self.stream.retr_as_stream(&path).map_err(map_ftp_err)?;
        let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
        let mut chunk = [0u8; 8192];
        let mut reached_eof = false;
        while buf.len() < max_bytes {
            let want = (max_bytes - buf.len()).min(chunk.len());
            let n = reader.read(&mut chunk[..want])?;
            if n == 0 {
                reached_eof = true;
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        if reached_eof {
            reader.finish().map_err(map_ftp_err)?;
            Ok((buf, false))
        } else {
            // 提前截斷大檔預覽時，不同 FTP 伺服器的 ABOR 回應數量不一，容易造成控制通道錯位；
            // 主動標記需重建連線以確保後續指令絕對同步。
            let _ = self.stream.abort(reader);
            Ok((buf, true))
        }
    }

    fn download_file(
        &mut self,
        remote_path: &str,
        out: &mut File,
        offset: u64,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), OpError> {
        let path = normalize_remote_path(remote_path);
        let _ = self.stream.transfer_type(FtpTransferType::Binary);
        let mut resumed = None;
        if offset > 0 {
            let _ = self.stream.resume_transfer(offset as usize);
            match self.stream.retr_as_stream(&path) {
                Ok(reader) => {
                    progress(offset);
                    resumed = Some(reader);
                }
                Err(_) => {
                    // 伺服器不支援 REST：從頭下載。
                    out.set_len(0).map_err(OpError::Io)?;
                    out.rewind().map_err(OpError::Io)?;
                }
            }
        }
        let mut reader = match resumed {
            Some(reader) => reader,
            None => self
                .stream
                .retr_as_stream(&path)
                .map_err(|e| OpError::Io(map_ftp_err(e)))?,
        };
        let mut buf = vec![0u8; STREAM_BUF_SIZE];
        let failure = loop {
            if cancel.load(Ordering::Relaxed) {
                break OpError::Cancelled(OpReport::default());
            }
            let n = match reader.read(&mut buf) {
                Ok(0) => return reader.finish().map_err(|e| OpError::Io(map_ftp_err(e))),
                Ok(n) => n,
                Err(err) => break OpError::Io(err),
            };
            if let Err(err) = out.write_all(&buf[..n]) {
                break OpError::Io(err);
            }
            progress(n as u64);
        };
        let _ = self.stream.abort(reader);
        Err(failure)
    }

    fn file_size(&mut self, remote_path: &str) -> io::Result<u64> {
        let path = normalize_remote_path(remote_path);
        let _ = self.stream.transfer_type(FtpTransferType::Binary);
        let size = self.stream.size(&path).map_err(map_ftp_err)?;
        Ok(size as u64)
    }

    /// 由 `LIST` 取得權限；伺服器不支援或格式不明時回傳 `None`。
    fn attributes(&mut self, remote_path: &str) -> Option<RemoteAttributes> {
        use suppaftp::list::PosixPexQuery::{Group, Others, Owner};
        let path = normalize_remote_path(remote_path);
        let lines = self.stream.list(Some(&path)).ok()?;
        let line = lines.iter().find(|line| line.starts_with('-'))?;
        let file = FtpListFile::try_from(line.as_str()).ok()?;
        let mut mode = 0;
        for who in [Owner, Group, Others] {
            mode = mode << 3
                | u32::from(file.can_read(who)) << 2
                | u32::from(file.can_write(who)) << 1
                | u32::from(file.can_execute(who));
        }
        Some(RemoteAttributes { mode, owner: None })
    }

    fn set_attributes(&mut self, remote_path: &str, attributes: RemoteAttributes) {
        let path = normalize_remote_path(remote_path);
        let _ = self
            .stream
            .site(format!("CHMOD {:o} {path}", attributes.mode));
    }

    fn upload_file(
        &mut self,
        input: &mut File,
        remote_dest: &str,
        offset: u64,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), UploadError> {
        let path = normalize_remote_path(remote_dest);
        let _ = self.stream.transfer_type(FtpTransferType::Binary);
        let mut resumed = None;
        if offset > 0 {
            let _ = self.stream.resume_transfer(offset as usize);
            // 伺服器不支援 REST 時改為從頭上傳。
            resumed = self.stream.put_with_stream(&path).ok();
        }
        let start = if resumed.is_some() { offset } else { 0 };
        input.seek(SeekFrom::Start(start))?;
        let mut writer = match resumed {
            Some(writer) => writer,
            None => self
                .stream
                .put_with_stream(&path)
                .map_err(|e| UploadError::from_open(map_ftp_err(e)))?,
        };
        progress(start);
        let mut buf = vec![0u8; STREAM_BUF_SIZE];
        let failure = loop {
            if cancel.load(Ordering::Relaxed) {
                break OpError::Cancelled(OpReport::default());
            }
            let n = match input.read(&mut buf) {
                Ok(0) => {
                    writer.flush()?;
                    writer.finish().map_err(map_ftp_err)?;
                    return Ok(());
                }
                Ok(n) => n,
                Err(err) => break OpError::Io(err),
            };
            if let Err(err) = writer.write_all(&buf[..n]) {
                break OpError::Io(err);
            }
            progress(n as u64);
        };
        let _ = self.stream.abort(writer);
        Err(failure.into())
    }

    fn disconnect(&mut self) {
        let _ = self.stream.quit();
    }
}

/// 尚未記錄在 `known_hosts` 的主機金鑰。包在連線錯誤的 `io::Error` 內，
/// 供 UI 顯示指紋並在使用者同意後呼叫 [`trust_host_key`]。
#[derive(Clone, Debug)]
pub struct UnknownHostKey {
    host: String,
    port: u16,
    key: PublicKey,
    /// 此主機已有其他類型的金鑰紀錄；伺服器卻沒有出示該金鑰，需提高警覺。
    pub other_key_recorded: bool,
}

impl UnknownHostKey {
    /// OpenSSH 格式的 SHA-256 指紋（`SHA256:...`）。
    pub fn fingerprint(&self) -> String {
        self.key.fingerprint(HashAlg::Sha256).to_string()
    }

    /// 金鑰類型，例如 `ssh-ed25519`。
    pub fn algorithm(&self) -> String {
        self.key.algorithm().to_string()
    }
}

impl fmt::Display for UnknownHostKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&tr!(
            "The host key of {} is not trusted yet: {}",
            self.host,
            self.fingerprint()
        ))
    }
}

impl std::error::Error for UnknownHostKey {}

/// 從連線錯誤取出待確認的主機金鑰。
pub fn unknown_host_key(err: &io::Error) -> Option<&UnknownHostKey> {
    err.get_ref()?.downcast_ref()
}

/// 將使用者確認過的主機金鑰寫入 `known_hosts`。
pub fn trust_host_key(host_key: &UnknownHostKey) -> io::Result<()> {
    let path = known_hosts_path()?;
    #[cfg(unix)]
    if let Some(dir) = path.parent()
        && !dir.exists()
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(dir)?;
    }
    learn_known_hosts_path(&host_key.host, host_key.port, &host_key.key, path)
        .map_err(|e| io::Error::other(e.to_string()))
}

/// 與 OpenSSH 共用的 `known_hosts`；測試改用暫存檔，不碰使用者的檔案。
fn known_hosts_path() -> io::Result<PathBuf> {
    if cfg!(test) {
        return Ok(
            std::env::temp_dir().join(format!("rscommander_known_hosts_{}", std::process::id()))
        );
    }
    std::env::home_dir()
        .map(|home| home.join(".ssh").join("known_hosts"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, tr!("Home folder not found.")))
}

/// 比對伺服器出示的金鑰與 `known_hosts` 中該主機的紀錄。
fn verify_host_key(host: &str, port: u16, key: &PublicKey, known: &[PublicKey]) -> io::Result<()> {
    if known.iter().any(|k| k.key_data() == key.key_data()) {
        return Ok(());
    }
    if known.iter().any(|k| k.algorithm() == key.algorithm()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr!(
                "WARNING: the host key of {} has changed. Someone may be intercepting the connection. New key: {}. If the change is expected, remove the old entry from {} and connect again.",
                host,
                key.fingerprint(HashAlg::Sha256),
                known_hosts_path()?.display()
            ),
        ));
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        UnknownHostKey {
            host: host.to_string(),
            port,
            key: key.clone(),
            other_key_recorded: !known.is_empty(),
        },
    ))
}

/// `russh` 客戶端事件處理器：核對主機金鑰。
struct SshClientHandler {
    host: String,
    port: u16,
    known: Vec<PublicKey>,
    /// 拒絕原因；`russh` 只會回報籠統的 `UnknownKey`。
    rejection: Arc<Mutex<Option<io::Error>>>,
}

impl russh::client::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // 沒有向伺服器要求憑證，因此只接受一般公鑰。
        let PublicKeyOrCertificate::PublicKey { key, .. } = server_public_key else {
            return Ok(false);
        };
        match verify_host_key(&self.host, self.port, key, &self.known) {
            Ok(()) => Ok(true),
            Err(err) => {
                *self.rejection.lock().unwrap_or_else(|e| e.into_inner()) = Some(err);
                Ok(false)
            }
        }
    }
}

/// 透過專屬單執行緒 Tokio Runtime 執行的 SFTP 連線後端。
struct SftpBackend {
    runtime: tokio::runtime::Runtime,
    _ssh: russh::client::Handle<SshClientHandler>,
    sftp: SftpSession,
}

impl SftpBackend {
    fn connect(spec: &RemoteConnectionSpec) -> io::Result<(Self, String)> {
        let profile = &spec.profile;
        profile.validate()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;

        // OpenSSH 以小寫記錄主機名稱。
        let host = profile.host.trim().to_ascii_lowercase();
        let known: Vec<PublicKey> = known_host_keys_path(&host, profile.port, known_hosts_path()?)
            .map_err(|e| io::Error::other(tr!("Cannot read known_hosts: {}", e)))?
            .into_iter()
            .map(|(_, key)| key)
            .collect();
        // 優先協商已有紀錄的金鑰類型，避免同一台主機因換了類型而被當成未知主機。
        let mut preferred = russh::Preferred::default();
        preferred.key.to_mut().sort_by_key(|alg| {
            !known
                .iter()
                .any(|k| std::mem::discriminant(&k.algorithm()) == std::mem::discriminant(alg))
        });
        let rejection = Arc::new(Mutex::new(None));
        let handler = SshClientHandler {
            host,
            port: profile.port,
            known,
            rejection: rejection.clone(),
        };

        let (ssh, sftp, initial_dir) = runtime.block_on(async {
            let mut ssh_cfg = russh::client::Config::default();
            ssh_cfg.preferred = preferred;
            ssh_cfg.inactivity_timeout = Some(Duration::from_secs(300));
            ssh_cfg.keepalive_interval = Some(Duration::from_secs(30));
            let addr = (profile.host.trim(), profile.port);
            let mut handle = tokio::time::timeout(
                CONNECT_TIMEOUT,
                russh::client::connect(Arc::new(ssh_cfg), addr, handler),
            )
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    tr!("Connection timed out while connecting to SFTP server."),
                )
            })?
            .map_err(|e| {
                let rejected = rejection.lock().unwrap_or_else(|e| e.into_inner()).take();
                rejected.unwrap_or_else(|| io::Error::other(format!("SSH connect failed: {}", e)))
            })?;

            let user = profile.username.trim();
            let key_path = profile.key_path.trim();
            let auth_ok = if !key_path.is_empty() {
                let passphrase = if spec.credentials.password.is_empty() {
                    None
                } else {
                    Some(spec.credentials.password.as_str())
                };
                let key = load_secret_key(key_path, passphrase).map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("Failed to load private key: {}", e),
                    )
                })?;
                let hash_alg = handle
                    .best_supported_rsa_hash()
                    .await
                    .map_err(|e| io::Error::other(e.to_string()))?
                    .flatten();
                handle
                    .authenticate_publickey(
                        user,
                        PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg),
                    )
                    .await
                    .map_err(|e| io::Error::other(format!("SSH key auth failed: {}", e)))?
                    .success()
            } else {
                handle
                    .authenticate_password(user, &spec.credentials.password)
                    .await
                    .map_err(|e| io::Error::other(format!("SSH password auth failed: {}", e)))?
                    .success()
            };

            if !auth_ok {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    tr!("SFTP authentication failed."),
                ));
            }

            let channel = handle
                .channel_open_session()
                .await
                .map_err(|e| io::Error::other(format!("SSH channel failed: {}", e)))?;
            channel
                .request_subsystem(true, "sftp")
                .await
                .map_err(|e| io::Error::other(format!("SFTP subsystem failed: {}", e)))?;
            let sftp = SftpSession::new(channel.into_stream())
                .await
                .map_err(|e| io::Error::other(format!("SFTP init failed: {}", e)))?;
            sftp.set_timeout(IO_TIMEOUT.as_secs());

            let initial_dir = if !profile.remote_dir.trim().is_empty() {
                let target = normalize_remote_path(profile.remote_dir.trim());
                sftp.canonicalize(target.as_str())
                    .await
                    .map(|s| normalize_remote_path(s.as_str()))
                    .map_err(|e| io::Error::other(format!("Remote folder not accessible: {}", e)))?
            } else {
                sftp.canonicalize(".")
                    .await
                    .map(|s| normalize_remote_path(s.as_str()))
                    .unwrap_or_else(|_| "/".to_string())
            };

            Ok::<_, io::Error>((handle, sftp, initial_dir))
        })?;

        Ok((
            Self {
                runtime,
                _ssh: ssh,
                sftp,
            },
            initial_dir,
        ))
    }

    fn list_dir(&mut self, remote_dir: &str) -> io::Result<Vec<FileEntry>> {
        let dir = normalize_remote_path(remote_dir);
        self.runtime.block_on(async {
            let entries = self
                .sftp
                .read_dir(dir.as_str())
                .await
                .map_err(|e| io::Error::other(e.to_string()))?;
            let mut out = Vec::new();
            for item in entries {
                let name = item.file_name();
                let meta = item.metadata();
                let ft = item.file_type();
                let kind = match ft {
                    SftpFileType::Dir => EntryKind::Directory,
                    SftpFileType::Symlink => EntryKind::Symlink,
                    _ => EntryKind::File,
                };
                let symlink_is_dir = if kind == EntryKind::Symlink {
                    let full = join_remote_path(&dir, &name);
                    self.sftp
                        .metadata(full.as_str())
                        .await
                        .map(|m| m.file_type().is_dir())
                        .unwrap_or(false)
                } else {
                    false
                };
                let size = meta.size.unwrap_or(0);
                let modified = meta
                    .mtime
                    .map(|secs| UNIX_EPOCH + Duration::from_secs(secs as u64));
                let readonly = meta.permissions.is_some_and(|p| (p & 0o200) == 0);
                if let Some(entry) =
                    build_remote_entry(&dir, name, kind, size, modified, readonly, symlink_is_dir)
                {
                    out.push(entry);
                }
            }
            Ok(out)
        })
    }

    fn mkdir(&mut self, remote_dir: &str) -> io::Result<()> {
        let dir = normalize_remote_path(remote_dir);
        self.runtime.block_on(async {
            self.sftp
                .create_dir(dir.as_str())
                .await
                .map_err(|e| io::Error::other(e.to_string()))
        })
    }

    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        let old_path = normalize_remote_path(from);
        let new_path = normalize_remote_path(to);
        self.runtime.block_on(async {
            match self
                .sftp
                .posix_rename(old_path.as_str(), new_path.as_str())
                .await
            {
                Ok(true) => Ok(()),
                Ok(false) => self
                    .sftp
                    .rename(old_path.as_str(), new_path.as_str())
                    .await
                    .map_err(map_sftp_err),
                Err(err) => Err(map_sftp_err(err)),
            }
        })
    }

    fn remove_file(&mut self, remote_path: &str) -> io::Result<()> {
        let path = normalize_remote_path(remote_path);
        self.runtime.block_on(async {
            self.sftp
                .remove_file(path.as_str())
                .await
                .map_err(map_sftp_err)
        })
    }

    fn remove_dir(&mut self, remote_path: &str) -> io::Result<()> {
        let path = normalize_remote_path(remote_path);
        self.runtime.block_on(async {
            self.sftp
                .remove_dir(path.as_str())
                .await
                .map_err(|e| io::Error::other(e.to_string()))
        })
    }

    fn read_file_prefix(&mut self, remote_path: &str, max_bytes: usize) -> io::Result<Vec<u8>> {
        let path = normalize_remote_path(remote_path);
        self.runtime.block_on(async {
            let mut file = self
                .sftp
                .open(path.as_str())
                .await
                .map_err(|e| io::Error::other(e.to_string()))?;
            let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
            let mut chunk = [0u8; 8192];
            while buf.len() < max_bytes {
                let want = (max_bytes - buf.len()).min(chunk.len());
                let n = file.read(&mut chunk[..want]).await?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let _ = file.shutdown().await;
            Ok(buf)
        })
    }

    fn download_file(
        &mut self,
        remote_path: &str,
        out: &mut File,
        offset: u64,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), OpError> {
        let path = normalize_remote_path(remote_path);
        self.runtime.block_on(async {
            let mut remote = self
                .sftp
                .open(path.as_str())
                .await
                .map_err(|e| OpError::Io(io::Error::other(e.to_string())))?;
            if offset > 0 {
                remote
                    .seek(SeekFrom::Start(offset))
                    .await
                    .map_err(OpError::Io)?;
                progress(offset);
            }
            let mut buf = vec![0u8; STREAM_BUF_SIZE];
            let result = loop {
                if cancel.load(Ordering::Relaxed) {
                    break Err(OpError::Cancelled(OpReport::default()));
                }
                let n = match remote.read(&mut buf).await {
                    Ok(0) => break Ok(()),
                    Ok(n) => n,
                    Err(err) => break Err(OpError::Io(err)),
                };
                if let Err(err) = out.write_all(&buf[..n]) {
                    break Err(OpError::Io(err));
                }
                progress(n as u64);
            };
            let _ = remote.shutdown().await;
            result
        })
    }

    fn file_size(&mut self, remote_path: &str) -> io::Result<u64> {
        let path = normalize_remote_path(remote_path);
        let meta = self
            .runtime
            .block_on(self.sftp.metadata(path.as_str()))
            .map_err(map_sftp_err)?;
        meta.size
            .ok_or_else(|| io::Error::other("The server did not report the file size"))
    }

    fn attributes(&mut self, remote_path: &str) -> Option<RemoteAttributes> {
        let path = normalize_remote_path(remote_path);
        let meta = self
            .runtime
            .block_on(self.sftp.metadata(path.as_str()))
            .ok()?;
        Some(RemoteAttributes {
            mode: meta.permissions? & 0o7777,
            owner: meta.uid.zip(meta.gid),
        })
    }

    fn set_attributes(&mut self, remote_path: &str, attributes: RemoteAttributes) {
        let path = normalize_remote_path(remote_path);
        self.runtime.block_on(async {
            // 變更擁有者會清除 setuid，所以先做；失敗時不保留 setuid / setgid。
            let mut mode = attributes.mode & 0o777;
            if let Some((uid, gid)) = attributes.owner {
                let owner = FileAttributes {
                    uid: Some(uid),
                    gid: Some(gid),
                    ..FileAttributes::empty()
                };
                if self.sftp.set_metadata(path.as_str(), owner).await.is_ok() {
                    mode = attributes.mode;
                }
            }
            let permissions = FileAttributes {
                permissions: Some(mode),
                ..FileAttributes::empty()
            };
            let _ = self.sftp.set_metadata(path.as_str(), permissions).await;
        });
    }

    fn upload_file(
        &mut self,
        input: &mut File,
        remote_dest: &str,
        offset: u64,
        // 新檔案的權限；取代既有檔案時沿用原權限，內容不會短暫對外開放。
        mode: Option<u32>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), UploadError> {
        let path = normalize_remote_path(remote_dest);
        input.seek(SeekFrom::Start(offset))?;
        self.runtime.block_on(async {
            let flags = if offset > 0 {
                OpenFlags::WRITE
            } else {
                OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE
            };
            let attributes = FileAttributes {
                permissions: mode.map(|mode| mode & 0o777),
                ..FileAttributes::empty()
            };
            let mut remote = self
                .sftp
                .open_with_flags_and_attributes(path.as_str(), flags, attributes)
                .await
                .map_err(|e| UploadError::from_open(map_sftp_err(e)))?;
            if offset > 0 {
                remote.seek(SeekFrom::Start(offset)).await?;
            }
            progress(offset);
            let mut buf = vec![0u8; STREAM_BUF_SIZE];
            let failure = loop {
                if cancel.load(Ordering::Relaxed) {
                    break OpError::Cancelled(OpReport::default());
                }
                let n = match input.read(&mut buf) {
                    Ok(0) => {
                        remote.flush().await?;
                        remote.shutdown().await?;
                        return Ok(());
                    }
                    Ok(n) => n,
                    Err(err) => break OpError::Io(err),
                };
                if let Err(err) = remote.write_all(&buf[..n]).await {
                    break OpError::Io(err);
                }
                progress(n as u64);
            };
            let _ = remote.shutdown().await;
            Err(failure.into())
        })
    }

    fn disconnect(&mut self) {
        let _ = self.runtime.block_on(self.sftp.close());
    }
}

/// 將 `smb2::Error` 轉換為具語意的 `io::ErrorKind`，讓上層能分辨驗證失敗與網路異常。
fn map_smb_err(err: smb2::Error) -> io::Error {
    let kind = match err.kind() {
        smb2::ErrorKind::AuthRequired
        | smb2::ErrorKind::AccessDenied
        | smb2::ErrorKind::GuestSessionRefused
        | smb2::ErrorKind::SigningRequired => io::ErrorKind::PermissionDenied,
        smb2::ErrorKind::NotFound => io::ErrorKind::NotFound,
        smb2::ErrorKind::AlreadyExists => io::ErrorKind::AlreadyExists,
        smb2::ErrorKind::TimedOut => io::ErrorKind::TimedOut,
        smb2::ErrorKind::ConnectionLost | smb2::ErrorKind::SessionExpired => {
            io::ErrorKind::ConnectionReset
        }
        smb2::ErrorKind::InvalidData => io::ErrorKind::InvalidData,
        smb2::ErrorKind::Cancelled => io::ErrorKind::Interrupted,
        smb2::ErrorKind::Unsupported => io::ErrorKind::Unsupported,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, err.to_string())
}

fn smb_auth_retry_candidate(err: &smb2::Error) -> bool {
    matches!(
        err.kind(),
        smb2::ErrorKind::AuthRequired
            | smb2::ErrorKind::AccessDenied
            | smb2::ErrorKind::GuestSessionRefused
            | smb2::ErrorKind::SigningRequired
    )
}

fn require_smb_share_path(remote_path: &str) -> io::Result<(String, String)> {
    let norm = normalize_remote_path(remote_path);
    match super::smb_native::split_smb_remote_dir(&norm) {
        Some((share, sub)) if !sub.is_empty() => Ok((share, sub)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Select a share first."),
        )),
    }
}

/// 純 Rust SMB2/SMB3 後端（封裝 `smb2::SmbClient` 與分享樹狀連線快取）。
struct SmbBackend {
    runtime: tokio::runtime::Runtime,
    client: smb2::SmbClient,
    /// 小寫分享名稱 -> 已連線的 `Tree`。
    trees: HashMap<String, smb2::Tree>,
}

impl SmbBackend {
    fn connect(spec: &RemoteConnectionSpec) -> io::Result<(Self, String)> {
        let profile = &spec.profile;
        profile.validate()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;

        let host = profile.host.trim();
        let addr = if host.contains(':') && !host.starts_with('[') {
            format!("[{}]:{}", host, profile.port)
        } else {
            format!("{}:{}", host, profile.port)
        };
        let (domain, username) = super::smb_native::split_smb_user_domain(&profile.username);
        let password = spec.credentials.password.clone();

        let make_cfg = |user: String| smb2::ClientConfig {
            addr: addr.clone(),
            timeout: CONNECT_TIMEOUT,
            username: user,
            password: password.clone(),
            domain: domain.clone(),
            auto_reconnect: false,
            response_timeout: Some(IO_TIMEOUT),
            ..Default::default()
        };

        let client = runtime.block_on(async {
            match smb2::SmbClient::connect(make_cfg(username.clone())).await {
                Ok(client) => Ok(client),
                Err(err)
                    if username.is_empty()
                        && password.is_empty()
                        && smb_auth_retry_candidate(&err) =>
                {
                    // 部分 Samba 伺服器拒絕匿名 null session，但允許具名 `Guest` 登入。
                    smb2::SmbClient::connect(make_cfg("Guest".to_string()))
                        .await
                        .map_err(map_smb_err)
                }
                Err(err) => Err(map_smb_err(err)),
            }
        })?;

        let initial_dir = if profile.remote_dir.trim().is_empty() {
            "/".to_string()
        } else {
            normalize_remote_path(profile.remote_dir.trim())
        };

        let mut backend = Self {
            runtime,
            client,
            trees: HashMap::new(),
        };
        if let Some((share, _)) = super::smb_native::split_smb_remote_dir(&initial_dir) {
            Self::ensure_tree(
                &backend.runtime,
                &mut backend.client,
                &mut backend.trees,
                &share,
            )?;
        }
        Ok((backend, initial_dir))
    }

    fn ensure_tree<'a>(
        runtime: &tokio::runtime::Runtime,
        client: &mut smb2::SmbClient,
        trees: &'a mut HashMap<String, smb2::Tree>,
        share: &str,
    ) -> io::Result<&'a mut smb2::Tree> {
        let key = share.to_ascii_lowercase();
        if !trees.contains_key(&key) {
            let tree = runtime
                .block_on(client.connect_share(share))
                .map_err(map_smb_err)?;
            trees.insert(key.clone(), tree);
        }
        Ok(trees.get_mut(&key).expect("SMB share tree inserted"))
    }

    fn list_dir(&mut self, remote_dir: &str) -> io::Result<Vec<FileEntry>> {
        let dir = normalize_remote_path(remote_dir);
        let Some((share, sub)) = super::smb_native::split_smb_remote_dir(&dir) else {
            let shares = self
                .runtime
                .block_on(self.client.list_shares())
                .map_err(map_smb_err)?;
            let mut out = Vec::with_capacity(shares.len());
            for share in shares {
                if let Some(entry) =
                    build_remote_entry("/", share.name, EntryKind::Directory, 0, None, false, false)
                {
                    out.push(entry);
                }
            }
            return Ok(out);
        };

        let tree = Self::ensure_tree(&self.runtime, &mut self.client, &mut self.trees, &share)?;
        let entries = self
            .runtime
            .block_on(self.client.list_directory(tree, &sub))
            .map_err(map_smb_err)?;
        let mut out = Vec::with_capacity(entries.len());
        for item in entries {
            let is_link = item.is_link();
            let kind = if is_link {
                EntryKind::Symlink
            } else if item.is_directory {
                EntryKind::Directory
            } else {
                EntryKind::File
            };
            let symlink_is_dir = is_link && item.is_directory;
            let modified = item.modified.to_system_time();
            let readonly = item.attributes.is_readonly();
            if let Some(mut entry) = build_remote_entry(
                &dir,
                item.name,
                kind,
                item.size,
                modified,
                readonly,
                symlink_is_dir,
            ) {
                if item.attributes.is_hidden() {
                    entry.attributes |= FILE_ATTRIBUTE_HIDDEN;
                }
                out.push(entry);
            }
        }
        Ok(out)
    }

    fn mkdir(&mut self, remote_dir: &str) -> io::Result<()> {
        let (share, sub) = require_smb_share_path(remote_dir)?;
        let tree = Self::ensure_tree(&self.runtime, &mut self.client, &mut self.trees, &share)?;
        self.runtime
            .block_on(self.client.create_directory(tree, &sub))
            .map_err(map_smb_err)
    }

    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        let (share_from, sub_from) = require_smb_share_path(from)?;
        let (share_to, sub_to) = require_smb_share_path(to)?;
        if !share_from.eq_ignore_ascii_case(&share_to) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("Cannot rename across different SMB shares."),
            ));
        }
        let tree = Self::ensure_tree(
            &self.runtime,
            &mut self.client,
            &mut self.trees,
            &share_from,
        )?;
        self.runtime
            .block_on(self.client.rename_with(
                tree,
                &sub_from,
                &sub_to,
                smb2::RenameOptions::new().replace_if_exists(true),
            ))
            .map_err(map_smb_err)
    }

    fn remove_file(&mut self, remote_path: &str) -> io::Result<()> {
        let (share, sub) = require_smb_share_path(remote_path)?;
        let tree = Self::ensure_tree(&self.runtime, &mut self.client, &mut self.trees, &share)?;
        self.runtime.block_on(async {
            match self.client.delete_file(tree, &sub).await {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == smb2::ErrorKind::IsADirectory => self
                    .client
                    .delete_link(tree, &sub)
                    .await
                    .map_err(map_smb_err),
                Err(err) => Err(map_smb_err(err)),
            }
        })
    }

    fn remove_dir(&mut self, remote_path: &str) -> io::Result<()> {
        let (share, sub) = require_smb_share_path(remote_path)?;
        let tree = Self::ensure_tree(&self.runtime, &mut self.client, &mut self.trees, &share)?;
        self.runtime
            .block_on(self.client.delete_directory(tree, &sub))
            .map_err(map_smb_err)
    }

    fn read_file_prefix(&mut self, remote_path: &str, max_bytes: usize) -> io::Result<Vec<u8>> {
        let (share, sub) = require_smb_share_path(remote_path)?;
        let tree = Self::ensure_tree(&self.runtime, &mut self.client, &mut self.trees, &share)?;
        self.runtime.block_on(async {
            let reader = self
                .client
                .open_file_reader(tree, &sub)
                .await
                .map_err(map_smb_err)?;
            let want = (max_bytes as u64).min(reader.size());
            let data = if want == 0 {
                Vec::new()
            } else {
                reader.read_at(0, want).await.map_err(map_smb_err)?
            };
            let _ = reader.close().await;
            Ok(data)
        })
    }

    fn download_file(
        &mut self,
        remote_path: &str,
        out: &mut File,
        offset: u64,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), OpError> {
        let (share, sub) = require_smb_share_path(remote_path).map_err(OpError::Io)?;
        let tree = Self::ensure_tree(&self.runtime, &mut self.client, &mut self.trees, &share)
            .map_err(OpError::Io)?;
        self.runtime.block_on(async {
            if offset == 0 {
                let mut dl = self
                    .client
                    .download(tree, &sub)
                    .await
                    .map_err(|e| OpError::Io(map_smb_err(e)))?;
                while let Some(chunk) = dl.next_chunk().await {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(OpError::Cancelled(OpReport::default()));
                    }
                    let bytes = chunk.map_err(|e| OpError::Io(map_smb_err(e)))?;
                    if bytes.is_empty() {
                        continue;
                    }
                    out.write_all(&bytes).map_err(OpError::Io)?;
                    progress(bytes.len() as u64);
                }
                return Ok(());
            }

            let reader = self
                .client
                .open_file_reader(tree, &sub)
                .await
                .map_err(|e| OpError::Io(map_smb_err(e)))?;
            let total = reader.size();
            progress(offset);
            let mut pos = offset;
            let result = loop {
                if cancel.load(Ordering::Relaxed) {
                    break Err(OpError::Cancelled(OpReport::default()));
                }
                if pos >= total {
                    break Ok(());
                }
                let want = (total - pos).min(STREAM_BUF_SIZE as u64);
                let chunk = match reader.read_at(pos, want).await {
                    Ok(c) if c.is_empty() => break Ok(()),
                    Ok(c) => c,
                    Err(err) => break Err(OpError::Io(map_smb_err(err))),
                };
                if let Err(err) = out.write_all(&chunk) {
                    break Err(OpError::Io(err));
                }
                pos = pos.saturating_add(chunk.len() as u64);
                progress(chunk.len() as u64);
            };
            let _ = reader.close().await;
            result
        })
    }

    fn file_size(&mut self, remote_path: &str) -> io::Result<u64> {
        let (share, sub) = require_smb_share_path(remote_path)?;
        let tree = Self::ensure_tree(&self.runtime, &mut self.client, &mut self.trees, &share)?;
        let info = self
            .runtime
            .block_on(self.client.stat(tree, &sub))
            .map_err(map_smb_err)?;
        Ok(info.size)
    }

    fn upload_file(
        &mut self,
        input: &mut File,
        remote_dest: &str,
        offset: u64,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), UploadError> {
        let (share, sub) = require_smb_share_path(remote_dest).map_err(UploadError::from_open)?;
        input.seek(SeekFrom::Start(offset))?;
        let tree = Self::ensure_tree(&self.runtime, &mut self.client, &mut self.trees, &share)
            .map_err(UploadError::from_open)?;
        self.runtime.block_on(async {
            let mut writer = if offset > 0 {
                self.client
                    .create_file_writer_at(tree, &sub, offset)
                    .await
                    .map_err(|e| UploadError::from_open(map_smb_err(e)))?
            } else {
                self.client
                    .create_file_writer(tree, &sub)
                    .await
                    .map_err(|e| UploadError::from_open(map_smb_err(e)))?
            };
            progress(offset);
            let mut buf = vec![0u8; STREAM_BUF_SIZE];
            let failure = loop {
                if cancel.load(Ordering::Relaxed) {
                    break OpError::Cancelled(OpReport::default());
                }
                let n = match input.read(&mut buf) {
                    Ok(0) => {
                        writer
                            .finish()
                            .await
                            .map_err(|e| OpError::Io(map_smb_err(e)))?;
                        return Ok(());
                    }
                    Ok(n) => n,
                    Err(err) => break OpError::Io(err),
                };
                if let Err(err) = writer.write_chunk(&buf[..n]).await {
                    break OpError::Io(map_smb_err(err));
                }
                progress(n as u64);
            };
            let _ = writer.abort().await;
            Err(failure.into())
        })
    }

    fn disconnect(&mut self) {
        let trees: Vec<smb2::Tree> = self.trees.drain().map(|(_, t)| t).collect();
        self.runtime.block_on(async {
            for tree in trees {
                let _ = self.client.disconnect_share(&tree).await;
            }
        });
    }
}

/// 統一協定後端列舉。
enum RemoteBackend {
    Ftp(FtpBackend),
    Sftp(SftpBackend),
    Smb(Box<SmbBackend>),
}

impl RemoteBackend {
    fn connect(spec: &RemoteConnectionSpec) -> io::Result<(Self, String)> {
        match spec.profile.protocol {
            RemoteProtocol::Ftp | RemoteProtocol::Ftps => {
                let (b, dir) = FtpBackend::connect(spec)?;
                Ok((RemoteBackend::Ftp(b), dir))
            }
            RemoteProtocol::Sftp => {
                let (b, dir) = SftpBackend::connect(spec)?;
                Ok((RemoteBackend::Sftp(b), dir))
            }
            RemoteProtocol::Smb => {
                let (b, dir) = SmbBackend::connect(spec)?;
                Ok((RemoteBackend::Smb(Box::new(b)), dir))
            }
        }
    }

    fn list_dir(&mut self, remote_dir: &str) -> io::Result<Vec<FileEntry>> {
        match self {
            RemoteBackend::Ftp(b) => b.list_dir(remote_dir),
            RemoteBackend::Sftp(b) => b.list_dir(remote_dir),
            RemoteBackend::Smb(b) => b.list_dir(remote_dir),
        }
    }

    fn mkdir(&mut self, remote_dir: &str) -> io::Result<()> {
        match self {
            RemoteBackend::Ftp(b) => b.mkdir(remote_dir),
            RemoteBackend::Sftp(b) => b.mkdir(remote_dir),
            RemoteBackend::Smb(b) => b.mkdir(remote_dir),
        }
    }

    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        match self {
            RemoteBackend::Ftp(b) => b.rename(from, to),
            RemoteBackend::Sftp(b) => b.rename(from, to),
            RemoteBackend::Smb(b) => b.rename(from, to),
        }
    }

    fn remove_file(&mut self, remote_path: &str) -> io::Result<()> {
        match self {
            RemoteBackend::Ftp(b) => b.remove_file(remote_path),
            RemoteBackend::Sftp(b) => b.remove_file(remote_path),
            RemoteBackend::Smb(b) => b.remove_file(remote_path),
        }
    }

    fn remove_dir(&mut self, remote_path: &str) -> io::Result<()> {
        match self {
            RemoteBackend::Ftp(b) => b.remove_dir(remote_path),
            RemoteBackend::Sftp(b) => b.remove_dir(remote_path),
            RemoteBackend::Smb(b) => b.remove_dir(remote_path),
        }
    }

    fn read_file_prefix(
        &mut self,
        remote_path: &str,
        max_bytes: usize,
    ) -> io::Result<(Vec<u8>, bool)> {
        match self {
            RemoteBackend::Ftp(b) => b.read_file_prefix(remote_path, max_bytes),
            RemoteBackend::Sftp(b) => b
                .read_file_prefix(remote_path, max_bytes)
                .map(|v| (v, false)),
            RemoteBackend::Smb(b) => b
                .read_file_prefix(remote_path, max_bytes)
                .map(|v| (v, false)),
        }
    }

    /// 從 `offset` 起將遠端檔案寫入 `out`（游標須已在該位置）。
    fn download_file(
        &mut self,
        remote_path: &str,
        out: &mut File,
        offset: u64,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), OpError> {
        match self {
            RemoteBackend::Ftp(b) => b.download_file(remote_path, out, offset, cancel, progress),
            RemoteBackend::Sftp(b) => b.download_file(remote_path, out, offset, cancel, progress),
            RemoteBackend::Smb(b) => b.download_file(remote_path, out, offset, cancel, progress),
        }
    }

    fn file_size(&mut self, remote_path: &str) -> io::Result<u64> {
        match self {
            RemoteBackend::Ftp(b) => b.file_size(remote_path),
            RemoteBackend::Sftp(b) => b.file_size(remote_path),
            RemoteBackend::Smb(b) => b.file_size(remote_path),
        }
    }

    fn attributes(&mut self, remote_path: &str) -> Option<RemoteAttributes> {
        match self {
            RemoteBackend::Ftp(b) => b.attributes(remote_path),
            RemoteBackend::Sftp(b) => b.attributes(remote_path),
            RemoteBackend::Smb(_) => None,
        }
    }

    /// 盡力還原權限與擁有者；伺服器不允許時維持新檔案的設定。
    fn set_attributes(&mut self, remote_path: &str, attributes: RemoteAttributes) {
        match self {
            RemoteBackend::Ftp(b) => b.set_attributes(remote_path, attributes),
            RemoteBackend::Sftp(b) => b.set_attributes(remote_path, attributes),
            RemoteBackend::Smb(_) => {}
        }
    }

    /// 從 `offset` 起將 `input` 寫入遠端檔案；伺服器不支援續傳時從頭寫入。
    fn upload_file(
        &mut self,
        input: &mut File,
        remote_dest: &str,
        offset: u64,
        mode: Option<u32>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), UploadError> {
        match self {
            RemoteBackend::Ftp(b) => b.upload_file(input, remote_dest, offset, cancel, progress),
            RemoteBackend::Sftp(b) => {
                b.upload_file(input, remote_dest, offset, mode, cancel, progress)
            }
            RemoteBackend::Smb(b) => b.upload_file(input, remote_dest, offset, cancel, progress),
        }
    }

    fn disconnect(&mut self) {
        match self {
            RemoteBackend::Ftp(b) => b.disconnect(),
            RemoteBackend::Sftp(b) => b.disconnect(),
            RemoteBackend::Smb(b) => b.disconnect(),
        }
    }
}

/// 執行緒安全的遠端瀏覽工作階段（供面板瀏覽、mkdir、rename、檢視與重連共用）。
#[derive(Clone)]
pub struct RemoteSession {
    spec: RemoteConnectionSpec,
    backend: Arc<Mutex<Option<RemoteBackend>>>,
}

impl RemoteSession {
    /// 建立新的遠端連線，回傳工作階段與登入後的正規化初始遠端目錄。
    pub fn connect(spec: RemoteConnectionSpec) -> io::Result<(Self, String)> {
        let (backend, initial_dir) = RemoteBackend::connect(&spec)?;
        Ok((
            Self {
                spec,
                backend: Arc::new(Mutex::new(Some(backend))),
            },
            initial_dir,
        ))
    }

    /// 取得此連線的完整規格（供背景傳輸建立獨立連線使用）。
    pub fn spec(&self) -> &RemoteConnectionSpec {
        &self.spec
    }

    /// 執行唯讀遠端指令；若連線閒置斷開則嘗試重連並重試一次。
    fn with_backend_read<T>(
        &self,
        op: impl Fn(&mut RemoteBackend) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut guard = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let (fresh, _) = RemoteBackend::connect(&self.spec)?;
            *guard = Some(fresh);
        }
        let first = op(guard.as_mut().expect("backend initialized"));
        if first.is_ok() {
            return first;
        }
        if let Err(ref err) = first
            && matches!(
                err.kind(),
                io::ErrorKind::PermissionDenied
                    | io::ErrorKind::InvalidInput
                    | io::ErrorKind::NotFound
            )
        {
            return first;
        }
        if let Ok((mut fresh, _)) = RemoteBackend::connect(&self.spec) {
            let retry = op(&mut fresh);
            *guard = Some(fresh);
            return retry;
        }
        first
    }

    /// 執行寫入型遠端指令（mkdir / rename）；絕不對非冪等寫入靜默重試。
    fn with_backend_write<T>(
        &self,
        op: impl Fn(&mut RemoteBackend) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut guard = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let (fresh, _) = RemoteBackend::connect(&self.spec)?;
            *guard = Some(fresh);
        }
        op(guard.as_mut().expect("backend initialized"))
    }

    /// 列出指定遠端目錄內容。
    pub fn list_dir(&self, remote_dir: &str) -> io::Result<Vec<FileEntry>> {
        self.with_backend_read(|b| b.list_dir(remote_dir))
    }

    /// 在遠端建立目錄。
    pub fn mkdir(&self, remote_dir: &str) -> io::Result<()> {
        self.with_backend_write(|b| b.mkdir(remote_dir))
    }

    /// 遠端改名或同伺服器移動。
    pub fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        self.with_backend_write(|b| b.rename(from, to))
    }

    /// 讀取遠端檔案開頭最多 `max_bytes` 位元組（供 F3 Lister / Quick View 檢視）。
    pub fn read_file_prefix(&self, remote_path: &str, max_bytes: usize) -> io::Result<Vec<u8>> {
        let (bytes, reset_conn) =
            self.with_backend_read(|b| b.read_file_prefix(remote_path, max_bytes))?;
        if reset_conn {
            let mut guard = self.backend.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut old) = guard.take() {
                old.disconnect();
            }
        }
        Ok(bytes)
    }

    /// 主動中斷遠端連線。
    pub fn disconnect(&self) {
        let mut guard = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut b) = guard.take() {
            b.disconnect();
        }
    }
}

/// 開啟獨立遠端連線並執行下載（支援單／多檔與資料夾遞迴、暫停、取消與衝突處理）。
pub fn download_controlled(
    spec: &RemoteConnectionSpec,
    items: &[RemoteItem],
    local_dest_dir: &Path,
    policy: &ConflictPolicy,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&JobProgress),
) -> Result<OpReport, OpError> {
    if !local_dest_dir.is_dir() {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Destination folder does not exist."),
        )));
    }
    let (mut backend, _) = RemoteBackend::connect(spec).map_err(OpError::Io)?;
    let mut state = JobProgress {
        phase: tr!("Downloading").to_string(),
        current: tr!("Connecting...").to_string(),
        items_done: 0,
        items_total: items.len() as u64,
        bytes_done: 0,
        bytes_total: items.iter().filter(|i| !i.is_dir).map(|i| i.size).sum(),
        work_ratio: None,
    };
    progress(&state);

    let endpoint = spec.profile.endpoint_label();
    let mut report = OpReport::default();
    for item in items {
        if cancel.load(Ordering::Relaxed) {
            backend.disconnect();
            return Err(OpError::Cancelled(report));
        }
        let safe_name = validate_remote_segment(&item.name).map_err(OpError::Io)?;
        let local_target = local_dest_dir.join(safe_name);
        let res = if item.is_dir {
            download_dir_recursive(
                &mut backend,
                &endpoint,
                &item.remote_path,
                &local_target,
                policy,
                cancel,
                &mut state,
                &mut report,
                &mut progress,
                0,
            )
        } else {
            download_single_file(
                &mut backend,
                &item.remote_path,
                &local_target,
                &PartialDownload::new(&endpoint, &item.remote_path, item.size, item.modified),
                policy,
                cancel,
                &mut state,
                &mut report,
                &mut progress,
            )
        };
        if let Err(err) = res {
            backend.disconnect();
            return Err(match err {
                OpError::Cancelled(_) => OpError::Cancelled(report),
                other => other,
            });
        }
    }

    backend.disconnect();
    Ok(report)
}

/// 用於暫存檔名的短雜湊。
fn short_hash(text: &str) -> String {
    let digest = Sha256::digest(text);
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// 未完成下載的暫存檔。檔名由遠端位置、大小與修改時間決定，
/// 遠端檔案有變動時就不會接續到舊的內容。
struct PartialDownload {
    file_name: String,
    size: u64,
}

impl PartialDownload {
    fn new(endpoint: &str, remote_path: &str, size: u64, modified: Option<SystemTime>) -> Self {
        let tag = short_hash(&format!("{endpoint}\n{remote_path}\n{size}\n{modified:?}"));
        Self {
            file_name: format!(".rscmd-part-{tag}"),
            size,
        }
    }

    /// 下載到暫存檔，完成後才取代 `local_target`；回傳檔案大小。
    ///
    /// 傳輸中斷時保留暫存檔供下次接續；使用者取消或磁碟空間不足時刪除。
    fn download(
        &self,
        backend: &mut RemoteBackend,
        remote_path: &str,
        local_target: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64, OpError> {
        if local_target.is_dir() {
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::IsADirectory,
                tr!(
                    "A folder with the same name exists: {}",
                    local_target.display()
                ),
            )));
        }
        let partial = local_target.with_file_name(&self.file_name);
        let mut out = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&partial)
            .map_err(OpError::Io)?;
        // 前景與佇列可能同時下載同一個檔案；檔案系統不支援鎖定時略過此檢查。
        if let Err(TryLockError::WouldBlock) = out.try_lock() {
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::ResourceBusy,
                tr!("This file is already being downloaded: {}", remote_path),
            )));
        }
        let mut offset = out.metadata().map_err(OpError::Io)?.len();
        if offset >= self.size {
            offset = 0;
            out.set_len(0).map_err(OpError::Io)?;
        }
        out.seek(SeekFrom::Start(offset)).map_err(OpError::Io)?;

        let result = backend
            .download_file(remote_path, &mut out, offset, cancel, progress)
            .and_then(|()| out.metadata().map_err(OpError::Io));
        let kept = out.metadata().map_or(0, |meta| meta.len());
        drop(out);
        let err = match result {
            Ok(meta) if offset > 0 && meta.len() != self.size => OpError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                tr!(
                    "The remote file changed. Download it again: {}",
                    remote_path
                ),
            )),
            Ok(meta) => match fs::rename(&partial, local_target) {
                Ok(()) => return Ok(meta.len()),
                Err(err) => OpError::Io(err),
            },
            Err(OpError::Io(err))
                if kept > 0 && kept < self.size && err.kind() != io::ErrorKind::StorageFull =>
            {
                return Err(OpError::Io(io::Error::new(
                    err.kind(),
                    tr!("{} (Download again to resume.)", err),
                )));
            }
            Err(err) => err,
        };
        let _ = fs::remove_file(&partial);
        Err(err)
    }
}

#[allow(clippy::too_many_arguments)]
fn download_single_file(
    backend: &mut RemoteBackend,
    remote_path: &str,
    local_target: &Path,
    partial: &PartialDownload,
    policy: &ConflictPolicy,
    cancel: &AtomicBool,
    state: &mut JobProgress,
    report: &mut OpReport,
    progress: &mut dyn FnMut(&JobProgress),
) -> Result<(), OpError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(OpError::Cancelled(report.clone()));
    }
    state.current = remote_path.to_string();
    progress(state);

    if local_target.exists() && !policy.should_overwrite(local_target) {
        report.skipped += 1;
        state.items_done += 1;
        progress(state);
        return Ok(());
    }

    let mut chunk_cb = |delta: u64| {
        state.bytes_done += delta;
        progress(state);
    };
    let copied = partial.download(backend, remote_path, local_target, cancel, &mut chunk_cb)?;
    report.copied_files += 1;
    report.copied_bytes += copied;
    state.items_done += 1;
    progress(state);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn download_dir_recursive(
    backend: &mut RemoteBackend,
    endpoint: &str,
    remote_dir: &str,
    local_dir: &Path,
    policy: &ConflictPolicy,
    cancel: &AtomicBool,
    state: &mut JobProgress,
    report: &mut OpReport,
    progress: &mut dyn FnMut(&JobProgress),
    depth: usize,
) -> Result<(), OpError> {
    if depth >= MAX_RECURSION_DEPTH {
        return Err(OpError::Io(io::Error::other(
            "Maximum remote folder recursion depth exceeded",
        )));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(OpError::Cancelled(report.clone()));
    }
    fs::create_dir_all(local_dir).map_err(OpError::Io)?;

    let children = backend.list_dir(remote_dir).map_err(OpError::Io)?;
    // 動態納入掃描到的子檔案數與大小，讓進度條隨展開更新。
    state.items_total += children.len() as u64;
    for c in &children {
        if !c.is_dir_like() {
            state.bytes_total += c.size;
        }
    }
    progress(state);

    for child in children {
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled(report.clone()));
        }
        let safe_name = validate_remote_segment(&child.name).map_err(OpError::Io)?;
        let child_remote = join_remote_path(remote_dir, safe_name);
        let child_local = local_dir.join(safe_name);
        if child.is_dir() {
            download_dir_recursive(
                backend,
                endpoint,
                &child_remote,
                &child_local,
                policy,
                cancel,
                state,
                report,
                progress,
                depth + 1,
            )?;
            state.items_done += 1;
            progress(state);
        } else if child.kind == EntryKind::File {
            download_single_file(
                backend,
                &child_remote,
                &child_local,
                &PartialDownload::new(endpoint, &child_remote, child.size, child.modified),
                policy,
                cancel,
                state,
                report,
                progress,
            )?;
        } else {
            // 略過遠端 symlink，避免外部惡意連結逃逸本機目錄。
            report.skipped += 1;
            state.items_done += 1;
            progress(state);
        }
    }
    Ok(())
}

/// 預先掃描本機來源檔案數與位元組總量，供上傳進度條準確顯示百分比。
fn scan_local_upload_totals(sources: &[PathBuf]) -> (usize, u64) {
    let mut items = 0usize;
    let mut bytes = 0u64;
    let mut stack: Vec<(PathBuf, usize)> = sources.iter().cloned().map(|p| (p, 0)).collect();
    while let Some((path, depth)) = stack.pop() {
        if depth >= MAX_RECURSION_DEPTH {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        items += 1;
        if meta.is_dir() {
            if let Ok(rd) = fs::read_dir(&path) {
                for entry in rd.flatten() {
                    stack.push((entry.path(), depth + 1));
                }
            }
        } else if meta.is_file() {
            bytes += meta.len();
        }
    }
    (items, bytes)
}

/// 遠端資料夾內的項目，以名稱查詢。
type RemoteListing = HashMap<String, FileEntry>;

/// 列出上傳目的地。必須略過既有檔案時，列不出來就是錯誤；
/// 否則回傳 `None`，改為直接寫入目標檔案。
fn upload_listing(
    backend: &mut RemoteBackend,
    dir: &str,
    overwrite: bool,
) -> Result<Option<RemoteListing>, OpError> {
    match backend.list_dir(dir) {
        Ok(entries) => Ok(Some(
            entries.into_iter().map(|e| (e.name.clone(), e)).collect(),
        )),
        Err(_) if overwrite => Ok(None),
        Err(err) => Err(OpError::Io(err)),
    }
}

/// 上傳暫存檔的檔名開頭，後接 `short_hash`。
const PARTIAL_UPLOAD_PREFIX: &str = "rscmd-part-";

/// 超過此天數沒有寫入的上傳暫存檔視為已放棄；較新的可能還會續傳，或正由其他電腦上傳。
const STALE_PARTIAL_DAYS: u64 = 7;

/// 是否為已放棄的上傳暫存檔。名稱必須完全符合，因為 `-old` 結尾的是使用者原檔的備份。
/// 日期不可靠時一律保留。
fn is_stale_partial(entry: &FileEntry, now: SystemTime) -> bool {
    let named = entry
        .name
        .strip_prefix(PARTIAL_UPLOAD_PREFIX)
        .is_some_and(|tag| {
            tag.len() == 16 && tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
    let days = entry
        .modified
        .filter(|time| *time > UNIX_EPOCH)
        .and_then(|time| now.duration_since(time).ok())
        .map_or(0, |age| age.as_secs() / 86_400);
    // FTP 列表的近期日期沒有年份；跨年時若伺服器時區較快，剛寫入的檔案會被當成一年前。
    named
        && entry.kind == EntryKind::File
        && days >= STALE_PARTIAL_DAYS
        && !(364..=366).contains(&days)
}

/// 上傳完一個資料夾後，刪除其中已放棄的暫存檔；刪除失敗不影響上傳結果。
fn remove_stale_partials(
    backend: &mut RemoteBackend,
    dir: &str,
    listing: Option<&RemoteListing>,
    cancel: &AtomicBool,
) {
    let now = SystemTime::now();
    for entry in listing.into_iter().flat_map(HashMap::values) {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        // 取得名稱鎖，避免刪到同一行程中另一個作業正在續傳的檔案。
        if is_stale_partial(entry, now)
            && let Some(_active) = ActiveUpload::begin(&entry.name)
        {
            let _ = backend.remove_file(&join_remote_path(dir, &entry.name));
        }
    }
}

/// 目前行程正在寫入的遠端暫存檔。
static ACTIVE_UPLOADS: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// 持有期間，同一個檔案不能重複上傳到同一個位置。
struct ActiveUpload(String);

impl ActiveUpload {
    fn begin(name: &str) -> Option<Self> {
        let mut active = ACTIVE_UPLOADS.lock().unwrap_or_else(|e| e.into_inner());
        active
            .get_or_insert_default()
            .insert(name.to_string())
            .then(|| Self(name.to_string()))
    }
}

impl Drop for ActiveUpload {
    fn drop(&mut self) {
        let mut active = ACTIVE_UPLOADS.lock().unwrap_or_else(|e| e.into_inner());
        active.get_or_insert_default().remove(&self.0);
    }
}

/// 一次上傳作業的共用設定。
struct UploadMode {
    endpoint: String,
    /// 為 `false` 時略過遠端已存在的檔案。
    overwrite: bool,
    /// 伺服器不允許改名，之後的檔案都直接寫入目標。
    direct: bool,
}

impl UploadMode {
    /// 上傳到暫存檔，完成後才取代 `remote_target`；回傳檔案大小。
    ///
    /// 傳輸中斷時保留暫存檔供下次接續，使用者取消時刪除。暫存檔名由來源與目的地決定，
    /// 本機檔案有變動時就不會接續到舊的內容；檔名不以 `.` 開頭，因為 FTP 列表常隱藏這類檔案。
    #[allow(clippy::too_many_arguments)]
    fn upload(
        &mut self,
        backend: &mut RemoteBackend,
        local_path: &Path,
        meta: &fs::Metadata,
        remote_target: &str,
        listing: Option<&RemoteListing>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64, OpError> {
        let mut input = File::open(local_path).map_err(OpError::Io)?;
        let existing = listing.and_then(|names| names.get(remote_file_name(remote_target)));
        if existing.is_some_and(FileEntry::is_dir) {
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::IsADirectory,
                tr!("A folder with the same name exists: {}", remote_target),
            )));
        }
        // 改名會取代符號連結本身，也會繞過唯讀權限，這些檔案交由伺服器決定能否寫入。
        let replaceable = existing.is_none_or(|entry| {
            entry.kind == EntryKind::File && entry.attributes & FILE_ATTRIBUTE_READONLY == 0
        });
        if let Some(listing) = listing
            && replaceable
            && !self.direct
        {
            let done = self.upload_via_partial(
                backend,
                &mut input,
                local_path,
                meta,
                remote_target,
                existing.is_some(),
                listing,
                cancel,
                progress,
            )?;
            if done {
                return Ok(meta.len());
            }
        }
        backend
            .upload_file(&mut input, remote_target, 0, None, cancel, progress)
            .map_err(UploadError::into_op)?;
        input.stream_position().map_err(OpError::Io)
    }

    /// 回傳 `false` 表示伺服器不允許建立暫存檔或改名，目標檔案未變動。
    #[allow(clippy::too_many_arguments)]
    fn upload_via_partial(
        &mut self,
        backend: &mut RemoteBackend,
        input: &mut File,
        local_path: &Path,
        meta: &fs::Metadata,
        remote_target: &str,
        target_exists: bool,
        listing: &RemoteListing,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<bool, OpError> {
        let size = meta.len();
        let name = format!(
            "{PARTIAL_UPLOAD_PREFIX}{}",
            short_hash(&format!(
                "{}\n{remote_target}\n{}\n{size}\n{:?}",
                self.endpoint,
                local_path.display(),
                meta.modified().ok()
            ))
        );
        let Some(_active) = ActiveUpload::begin(&name) else {
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::ResourceBusy,
                tr!("This file is already being uploaded: {}", remote_target),
            )));
        };
        let dir = parent_remote_path(remote_target).unwrap_or_else(|| "/".to_string());
        let partial = join_remote_path(&dir, &name);
        let offset = if listing.contains_key(&name) {
            backend
                .file_size(&partial)
                .ok()
                .filter(|kept| *kept <= size)
                .unwrap_or(0)
        } else {
            0
        };
        let attributes = if target_exists {
            backend.attributes(remote_target)
        } else {
            None
        };

        let mut sent = 0;
        let mut count = |delta: u64| {
            sent += delta;
            progress(delta);
        };
        let mode = attributes.map(|a| a.mode);
        match backend.upload_file(input, &partial, offset, mode, cancel, &mut count) {
            Ok(()) => {}
            Err(UploadError::Refused(_)) => return Ok(false),
            Err(UploadError::Failed(OpError::Io(err))) if sent > 0 => {
                return Err(OpError::Io(io::Error::new(
                    err.kind(),
                    tr!("{} (Upload again to resume.)", err),
                )));
            }
            Err(UploadError::Failed(err)) => {
                let _ = backend.remove_file(&partial);
                return Err(err);
            }
        }
        // 接續的位置若與伺服器實際寫入的不同，大小就會不符。
        if offset > 0 && backend.file_size(&partial).map_err(OpError::Io)? != size {
            let _ = backend.remove_file(&partial);
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                tr!(
                    "The uploaded file is incomplete. Upload it again: {}",
                    remote_target
                ),
            )));
        }
        if let Some(attributes) = attributes {
            backend.set_attributes(&partial, attributes);
        }
        match replace_remote_file(backend, &partial, remote_target, target_exists) {
            Ok(()) => Ok(true),
            Err(err) if rename_refused(&err) => {
                // 有些伺服器只允許上傳；記住結果，避免每個檔案都傳兩次。
                self.direct = true;
                let _ = backend.remove_file(&partial);
                Ok(false)
            }
            Err(err) => Err(OpError::Io(err)),
        }
    }
}

/// 伺服器有回應但不接受改名，而不是連線中斷。
fn rename_refused(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::Other
    )
}

/// 以 `partial` 取代 `target`。伺服器不允許改名到既有檔案時，先將原檔改名保留，失敗則還原。
fn replace_remote_file(
    backend: &mut RemoteBackend,
    partial: &str,
    target: &str,
    target_exists: bool,
) -> io::Result<()> {
    let err = match backend.rename(partial, target) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };
    if !target_exists || !rename_refused(&err) {
        return Err(err);
    }
    let backup = format!("{partial}-old");
    backend.rename(target, &backup)?;
    if let Err(err) = backend.rename(partial, target) {
        return Err(match backend.rename(&backup, target) {
            Ok(()) => err,
            // 不可再直接寫入目標，因此不回報為「拒絕改名」。
            Err(_) => io::Error::new(
                io::ErrorKind::NotFound,
                tr!("{} (The original file was kept as {})", err, backup),
            ),
        });
    }
    let _ = backend.remove_file(&backup);
    Ok(())
}

/// 開啟獨立遠端連線並執行上傳（支援單／多檔與資料夾遞迴、暫停與取消）。
/// `overwrite` 為 `false` 時略過遠端已存在的檔案。
pub fn upload_controlled(
    spec: &RemoteConnectionSpec,
    local_sources: &[PathBuf],
    remote_dest_dir: &str,
    overwrite: bool,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&JobProgress),
) -> Result<OpReport, OpError> {
    let (items_total, bytes_total) = scan_local_upload_totals(local_sources);
    let mut state = JobProgress {
        phase: tr!("Uploading").to_string(),
        current: tr!("Connecting...").to_string(),
        items_done: 0,
        items_total: items_total as u64,
        bytes_done: 0,
        bytes_total,
        work_ratio: None,
    };
    progress(&state);

    let (mut backend, _) = RemoteBackend::connect(spec).map_err(OpError::Io)?;
    let dest_root = normalize_remote_path(remote_dest_dir);
    let mut mode = UploadMode {
        endpoint: spec.profile.endpoint_label(),
        overwrite,
        direct: false,
    };
    let listing = upload_listing(&mut backend, &dest_root, overwrite)?;
    let mut report = OpReport::default();

    for src in local_sources {
        if cancel.load(Ordering::Relaxed) {
            backend.disconnect();
            return Err(OpError::Cancelled(report));
        }
        let Some(name_os) = src.file_name() else {
            continue;
        };
        let name = name_os.to_string_lossy();
        let safe_name = match validate_remote_segment(&name) {
            Ok(s) => s,
            Err(err) => {
                backend.disconnect();
                return Err(OpError::Io(err));
            }
        };
        let remote_target = join_remote_path(&dest_root, safe_name);
        let res = upload_path_recursive(
            &mut backend,
            src,
            &remote_target,
            &mut mode,
            listing.as_ref(),
            cancel,
            &mut state,
            &mut report,
            &mut progress,
            0,
        );
        if let Err(err) = res {
            backend.disconnect();
            return Err(match err {
                OpError::Cancelled(_) => OpError::Cancelled(report),
                other => other,
            });
        }
    }

    remove_stale_partials(&mut backend, &dest_root, listing.as_ref(), cancel);
    backend.disconnect();
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn upload_path_recursive(
    backend: &mut RemoteBackend,
    local_path: &Path,
    remote_target: &str,
    mode: &mut UploadMode,
    // 遠端同一層的項目；`None` 表示無法列出。
    listing: Option<&RemoteListing>,
    cancel: &AtomicBool,
    state: &mut JobProgress,
    report: &mut OpReport,
    progress: &mut dyn FnMut(&JobProgress),
    depth: usize,
) -> Result<(), OpError> {
    if depth >= MAX_RECURSION_DEPTH {
        return Err(OpError::Io(io::Error::other(
            "Maximum folder recursion depth exceeded",
        )));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(OpError::Cancelled(report.clone()));
    }
    let meta = fs::symlink_metadata(local_path).map_err(OpError::Io)?;
    if meta.file_type().is_symlink() {
        report.skipped += 1;
        return Ok(());
    }
    state.current = local_path.to_string_lossy().into_owned();
    progress(state);

    if meta.is_dir() {
        // 目標遠端資料夾若已存在，部分伺服器會回報錯誤，直接繼續上傳內部檔案。
        let _ = backend.mkdir(remote_target);
        state.items_done += 1;
        progress(state);

        let child_listing = upload_listing(backend, remote_target, mode.overwrite)?;

        let mut children: Vec<PathBuf> = fs::read_dir(local_path)
            .map_err(OpError::Io)?
            .filter_map(|e| e.ok().map(|de| de.path()))
            .collect();
        children.sort();
        for child in children {
            let Some(name_os) = child.file_name() else {
                continue;
            };
            let name = name_os.to_string_lossy();
            let safe_name = validate_remote_segment(&name).map_err(OpError::Io)?;
            let child_remote = join_remote_path(remote_target, safe_name);
            upload_path_recursive(
                backend,
                &child,
                &child_remote,
                mode,
                child_listing.as_ref(),
                cancel,
                state,
                report,
                progress,
                depth + 1,
            )?;
        }
        remove_stale_partials(backend, remote_target, child_listing.as_ref(), cancel);
    } else if meta.is_file() {
        let name = remote_file_name(remote_target);
        if !mode.overwrite && listing.is_some_and(|names| names.contains_key(name)) {
            report.skipped += 1;
            state.items_done += 1;
            state.bytes_done += meta.len();
            progress(state);
            return Ok(());
        }
        let bytes_after = state.bytes_done + meta.len();
        let mut chunk_cb = |delta: u64| {
            // 改為直接寫入時會重傳，進度不超過檔案大小。
            state.bytes_done = (state.bytes_done + delta).min(bytes_after);
            progress(state);
        };
        let copied = mode.upload(
            backend,
            local_path,
            &meta,
            remote_target,
            listing,
            cancel,
            &mut chunk_cb,
        )?;
        report.copied_files += 1;
        report.copied_bytes += copied;
        state.items_done += 1;
        progress(state);
    }
    Ok(())
}

/// 開啟獨立遠端連線並執行遞迴刪除（檔案與資料夾皆可，支援進度與取消）。
pub fn delete_remote_controlled(
    spec: &RemoteConnectionSpec,
    items: &[RemoteItem],
    cancel: &AtomicBool,
    mut progress: impl FnMut(&JobProgress),
) -> Result<OpReport, OpError> {
    let mut state = JobProgress {
        phase: tr!("Deleting").to_string(),
        current: tr!("Connecting...").to_string(),
        items_done: 0,
        items_total: items.len() as u64,
        bytes_done: 0,
        bytes_total: 0,
        work_ratio: None,
    };
    progress(&state);

    let (mut backend, _) = RemoteBackend::connect(spec).map_err(OpError::Io)?;
    let mut report = OpReport::default();

    for item in items {
        if cancel.load(Ordering::Relaxed) {
            backend.disconnect();
            return Err(OpError::Cancelled(report));
        }
        let res = if item.is_dir {
            delete_remote_dir_recursive(
                &mut backend,
                &item.remote_path,
                cancel,
                &mut state,
                &mut report,
                &mut progress,
                0,
            )
        } else {
            state.current = item.remote_path.clone();
            progress(&state);
            backend
                .remove_file(&item.remote_path)
                .map_err(OpError::Io)
                .map(|()| {
                    report.removed += 1;
                    state.items_done += 1;
                    progress(&state);
                })
        };
        if let Err(err) = res {
            backend.disconnect();
            return Err(match err {
                OpError::Cancelled(_) => OpError::Cancelled(report),
                other => other,
            });
        }
    }

    backend.disconnect();
    Ok(report)
}

fn delete_remote_dir_recursive(
    backend: &mut RemoteBackend,
    remote_dir: &str,
    cancel: &AtomicBool,
    state: &mut JobProgress,
    report: &mut OpReport,
    progress: &mut dyn FnMut(&JobProgress),
    depth: usize,
) -> Result<(), OpError> {
    if depth >= MAX_RECURSION_DEPTH {
        return Err(OpError::Io(io::Error::other(
            "Maximum remote folder recursion depth exceeded",
        )));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(OpError::Cancelled(report.clone()));
    }
    let children = backend.list_dir(remote_dir).map_err(OpError::Io)?;
    state.items_total += children.len() as u64;
    progress(state);

    for child in children {
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled(report.clone()));
        }
        let safe_name = validate_remote_segment(&child.name).map_err(OpError::Io)?;
        let child_path = join_remote_path(remote_dir, safe_name);
        if child.is_dir() {
            delete_remote_dir_recursive(
                backend,
                &child_path,
                cancel,
                state,
                report,
                progress,
                depth + 1,
            )?;
        } else {
            state.current = child_path.clone();
            progress(state);
            backend.remove_file(&child_path).map_err(OpError::Io)?;
            report.removed += 1;
            state.items_done += 1;
            progress(state);
        }
    }

    state.current = remote_dir.to_string();
    progress(state);
    backend.remove_dir(remote_dir).map_err(OpError::Io)?;
    report.removed += 1;
    state.items_done += 1;
    progress(state);
    Ok(())
}

/// 只完成金鑰交換、拒絕所有登入的本機 SSH 伺服器，用來測試主機金鑰核對。
#[cfg(test)]
pub(crate) mod mock_ssh {
    use std::sync::Arc;

    use russh::keys::PrivateKey;
    use russh::keys::ssh_key::private::Ed25519Keypair;

    use super::{RemoteConnectionSpec, RemoteCredentials, RemoteProfile, RemoteProtocol};

    struct RejectAll;

    impl russh::server::Handler for RejectAll {
        type Error = russh::Error;
    }

    /// 由 `seed` 產生固定的主機金鑰。
    pub fn host_key(seed: u8) -> PrivateKey {
        PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
    }

    /// 啟動伺服器並回傳連線規格；執行緒隨測試行程結束。
    pub fn start(seed: u8) -> RemoteConnectionSpec {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut config = russh::server::Config::default();
            config.keys = vec![host_key(seed)];
            config.auth_rejection_time = std::time::Duration::ZERO;
            let config = Arc::new(config);
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                while let Ok((stream, _)) = listener.accept().await {
                    if let Ok(session) =
                        russh::server::run_stream(config.clone(), stream, RejectAll).await
                    {
                        let _ = session.await;
                    }
                }
            });
        });
        RemoteConnectionSpec {
            profile: RemoteProfile {
                name: "Mock SSH".to_string(),
                protocol: RemoteProtocol::Sftp,
                host: "127.0.0.1".to_string(),
                port,
                username: "user".to_string(),
                remote_dir: String::new(),
                key_path: String::new(),
                accept_invalid_certs: false,
            },
            credentials: RemoteCredentials {
                password: "pass".to_string(),
            },
        }
    }
}

/// 供離線單元測試與 `egui_kittest` 端對端測試使用的本機 loopback FTP 模擬伺服器。
#[cfg(test)]
pub(crate) mod mock_ftp {
    use std::fs::{self, File};
    use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use super::{RemoteConnectionSpec, RemoteCredentials, RemoteProfile, RemoteProtocol};

    /// `LIST` 的日期欄位（`Jan 02 2026`）。
    fn list_date(meta: &fs::Metadata) -> String {
        use crate::core::{config::DateFormat, platform::format_local_datetime_with};
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let date = format_local_datetime_with(meta.modified().unwrap(), DateFormat::DateOnly);
        let month: usize = date[5..7].parse().unwrap();
        format!("{} {} {}", MONTHS[month - 1], &date[8..], &date[..4])
    }

    /// 以本機資料夾作為根目錄的簡易 RFC 959 FTP 測試伺服器（僅監聽 `127.0.0.1`）。
    pub struct MockFtpServer {
        pub port: u16,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl MockFtpServer {
        /// 啟動模擬 FTP 伺服器，帳密固定為 `user` / `pass`。
        pub fn start(root: PathBuf) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock ftp");
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = stop.clone();
            let root_bg = root.clone();
            let handle = thread::spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let r = root_bg.clone();
                            thread::spawn(move || {
                                let _ = handle_client(stream, &r);
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                port,
                stop,
                handle: Some(handle),
            }
        }

        /// 產生指向此模擬伺服器的連線規格。
        pub fn spec(&self) -> RemoteConnectionSpec {
            RemoteConnectionSpec {
                profile: RemoteProfile {
                    name: "Mock FTP".to_string(),
                    protocol: RemoteProtocol::Ftp,
                    host: "127.0.0.1".to_string(),
                    port: self.port,
                    username: "user".to_string(),
                    remote_dir: String::new(),
                    key_path: String::new(),
                    accept_invalid_certs: false,
                },
                credentials: RemoteCredentials {
                    password: "pass".to_string(),
                },
            }
        }
    }

    impl Drop for MockFtpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn resolve_under_root(root: &Path, cwd: &str, arg: &str) -> PathBuf {
        let combined = if arg.starts_with('/') {
            super::normalize_remote_path(arg)
        } else {
            super::join_remote_path(cwd, arg)
        };
        let rel = combined.trim_start_matches('/');
        if rel.is_empty() {
            root.to_path_buf()
        } else {
            root.join(rel)
        }
    }

    /// `ls -l` 形式的檔案權限。
    fn file_perms(meta: &fs::Metadata) -> String {
        #[cfg(unix)]
        let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions());
        #[cfg(not(unix))]
        let mode = if meta.permissions().readonly() {
            0o444
        } else {
            0o644
        };
        let bits = (0..9).map(|i| {
            if mode & (0o400 >> i) == 0 {
                '-'
            } else {
                ['r', 'w', 'x'][i % 3]
            }
        });
        std::iter::once('-').chain(bits).collect()
    }

    fn handle_client(mut control: TcpStream, root: &Path) -> std::io::Result<()> {
        let mut reader = BufReader::new(control.try_clone()?);
        control.write_all(b"220 Mock FTP ready\r\n")?;
        let mut cwd = "/".to_string();
        let mut user = String::new();
        let mut pasv_listener: Option<TcpListener> = None;
        let mut rename_from: Option<PathBuf> = None;
        let mut restart = 0u64;

        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            let (cmd, arg) = match trimmed.split_once(' ') {
                Some((c, a)) => (c.to_ascii_uppercase(), a.trim()),
                None => (trimmed.to_ascii_uppercase(), ""),
            };
            match cmd.as_str() {
                "USER" => {
                    user = arg.to_string();
                    control.write_all(b"331 Password required\r\n")?;
                }
                "PASS" => {
                    if user == "user" && arg == "pass" {
                        control.write_all(b"230 Login successful\r\n")?;
                    } else {
                        control.write_all(b"530 Login incorrect\r\n")?;
                    }
                }
                "SYST" => control.write_all(b"215 UNIX Type: L8\r\n")?,
                "TYPE" => control.write_all(b"200 Type set\r\n")?,
                "NOOP" => control.write_all(b"200 OK\r\n")?,
                "PWD" => {
                    let msg = format!("257 \"{}\" is current directory\r\n", cwd);
                    control.write_all(msg.as_bytes())?;
                }
                "CWD" => {
                    let next = if arg.starts_with('/') {
                        super::normalize_remote_path(arg)
                    } else {
                        super::join_remote_path(&cwd, arg)
                    };
                    let fs_path = resolve_under_root(root, &cwd, &next);
                    if fs_path.is_dir() {
                        cwd = next;
                        control.write_all(b"250 Directory changed\r\n")?;
                    } else {
                        control.write_all(b"550 Directory not found\r\n")?;
                    }
                }
                "CDUP" => {
                    cwd = super::parent_remote_path(&cwd).unwrap_or_else(|| "/".to_string());
                    control.write_all(b"250 Directory changed\r\n")?;
                }
                "PASV" => {
                    let dl = TcpListener::bind("127.0.0.1:0")?;
                    let p = dl.local_addr()?.port();
                    let p1 = p / 256;
                    let p2 = p % 256;
                    pasv_listener = Some(dl);
                    let msg = format!("227 Entering Passive Mode (127,0,0,1,{},{})\r\n", p1, p2);
                    control.write_all(msg.as_bytes())?;
                }
                "EPSV" => {
                    let dl = TcpListener::bind("127.0.0.1:0")?;
                    let p = dl.local_addr()?.port();
                    pasv_listener = Some(dl);
                    let msg = format!("229 Entering Extended Passive Mode (|||{}|)\r\n", p);
                    control.write_all(msg.as_bytes())?;
                }
                "LIST" => {
                    let Some(dl) = pasv_listener.take() else {
                        control.write_all(b"425 Use PASV first\r\n")?;
                        continue;
                    };
                    let dir_path = if arg.is_empty() {
                        resolve_under_root(root, &cwd, ".")
                    } else {
                        resolve_under_root(root, &cwd, arg)
                    };
                    control.write_all(b"150 Opening ASCII mode data connection\r\n")?;
                    let (mut data, _) = dl.accept()?;
                    if let Ok(meta) = fs::metadata(&dir_path)
                        && meta.is_file()
                    {
                        let row = format!(
                            "{} 1 user group {:>10} Jan 01 00:00 {arg}\r\n",
                            file_perms(&meta),
                            meta.len()
                        );
                        let _ = data.write_all(row.as_bytes());
                    }
                    if let Ok(rd) = fs::read_dir(&dir_path) {
                        let mut entries: Vec<_> = rd.flatten().collect();
                        entries.sort_by_key(|e| e.file_name());
                        for e in entries {
                            let meta = match e.metadata() {
                                Ok(m) => m,
                                Err(_) => continue,
                            };
                            let perms = if meta.is_dir() {
                                "drwxr-xr-x".to_string()
                            } else {
                                file_perms(&meta)
                            };
                            let size = if meta.is_dir() { 0 } else { meta.len() };
                            let name = e.file_name().to_string_lossy().into_owned();
                            let row = format!(
                                "{} 1 user group {:>10} {} {}\r\n",
                                perms,
                                size,
                                list_date(&meta),
                                name
                            );
                            let _ = data.write_all(row.as_bytes());
                        }
                    }
                    drop(data);
                    control.write_all(b"226 Transfer complete\r\n")?;
                }
                "REST" => {
                    restart = arg.parse().unwrap_or(0);
                    control.write_all(b"350 Restarting\r\n")?;
                }
                // 檔名含 `flaky`：從頭下載時只送一半就斷線；含 `norest`：拒絕續傳。
                "RETR" => {
                    let offset = std::mem::take(&mut restart);
                    if offset > 0 && arg.contains("norest") {
                        control.write_all(b"554 Restart not supported\r\n")?;
                        continue;
                    }
                    let Some(dl) = pasv_listener.take() else {
                        control.write_all(b"425 Use PASV first\r\n")?;
                        continue;
                    };
                    let target = resolve_under_root(root, &cwd, arg);
                    match File::open(&target) {
                        Ok(mut f) => {
                            f.seek(SeekFrom::Start(offset))?;
                            let flaky = offset == 0 && arg.contains("flaky");
                            let limit = if flaky {
                                f.metadata()?.len() / 2
                            } else {
                                u64::MAX
                            };
                            let mut f = f.take(limit);
                            control.write_all(b"150 Opening BINARY data connection\r\n")?;
                            let (mut data, _) = dl.accept()?;
                            let mut buf = [0u8; 8192];
                            loop {
                                let n = f.read(&mut buf)?;
                                if n == 0 {
                                    break;
                                }
                                if data.write_all(&buf[..n]).is_err() {
                                    break;
                                }
                            }
                            drop(data);
                            control.write_all(if flaky {
                                b"426 Connection closed\r\n"
                            } else {
                                b"226 Transfer complete\r\n"
                            })?;
                        }
                        Err(_) => control.write_all(b"550 File not found\r\n")?,
                    }
                }
                "SIZE" => match fs::metadata(resolve_under_root(root, &cwd, arg)) {
                    Ok(meta) => {
                        control.write_all(format!("213 {}\r\n", meta.len()).as_bytes())?;
                    }
                    Err(_) => control.write_all(b"550 File not found\r\n")?,
                },
                #[cfg(unix)]
                "SITE" => {
                    let mut parts = arg.splitn(3, ' ').skip(1);
                    let mode = u32::from_str_radix(parts.next().unwrap_or(""), 8).unwrap();
                    let target = resolve_under_root(root, &cwd, parts.next().unwrap_or(""));
                    let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
                    fs::set_permissions(target, mode)?;
                    control.write_all(b"200 CHMOD ok\r\n")?;
                }
                // 路徑含 `flaky`：從頭上傳時只收 150000 位元組就斷線；含 `norest`：拒絕續傳；
                // 含 `nocreate`：不允許建立新檔案。
                "STOR" => {
                    let offset = std::mem::take(&mut restart);
                    if offset > 0 && arg.contains("norest") {
                        control.write_all(b"554 Restart not supported\r\n")?;
                        continue;
                    }
                    let Some(dl) = pasv_listener.take() else {
                        control.write_all(b"425 Use PASV first\r\n")?;
                        continue;
                    };
                    let target = resolve_under_root(root, &cwd, arg);
                    if arg.contains("nocreate") && !target.exists() {
                        control.write_all(b"553 Cannot create file\r\n")?;
                        continue;
                    }
                    let opened = File::options()
                        .write(true)
                        .create(true)
                        .truncate(offset == 0)
                        .open(&target);
                    match opened {
                        Ok(mut f) => {
                            f.seek(SeekFrom::Start(offset))?;
                            control.write_all(b"150 Opening BINARY data connection\r\n")?;
                            let (data, _) = dl.accept()?;
                            let flaky = offset == 0 && arg.contains("flaky");
                            let limit = if flaky { 150_000 } else { u64::MAX };
                            std::io::copy(&mut data.take(limit), &mut f)?;
                            control.write_all(if flaky {
                                b"426 Connection closed\r\n"
                            } else {
                                b"226 Transfer complete\r\n"
                            })?;
                        }
                        Err(_) => control.write_all(b"550 Cannot create file\r\n")?,
                    }
                }
                "MKD" => {
                    let target = resolve_under_root(root, &cwd, arg);
                    if fs::create_dir(&target).is_ok() {
                        control.write_all(b"257 Directory created\r\n")?;
                    } else {
                        control.write_all(b"550 Cannot create directory\r\n")?;
                    }
                }
                "RMD" => {
                    let target = resolve_under_root(root, &cwd, arg);
                    if fs::remove_dir(&target).is_ok() {
                        control.write_all(b"250 Directory removed\r\n")?;
                    } else {
                        control.write_all(b"550 Cannot remove directory\r\n")?;
                    }
                }
                "DELE" => {
                    let target = resolve_under_root(root, &cwd, arg);
                    if fs::remove_file(&target).is_ok() {
                        control.write_all(b"250 File deleted\r\n")?;
                    } else {
                        control.write_all(b"550 Cannot delete file\r\n")?;
                    }
                }
                "RNFR" => {
                    let target = resolve_under_root(root, &cwd, arg);
                    if target.exists() && !arg.contains("norename") {
                        rename_from = Some(target);
                        control.write_all(b"350 Ready for RNTO\r\n")?;
                    } else {
                        control.write_all(b"550 Source not found\r\n")?;
                    }
                }
                "RNTO" => {
                    let target = resolve_under_root(root, &cwd, arg);
                    // 路徑含 `noreplace`：不允許改名到既有檔案。
                    if let Some(src) = rename_from.take()
                        && !(arg.contains("noreplace") && target.exists())
                        && fs::rename(&src, &target).is_ok()
                    {
                        control.write_all(b"250 Renamed\r\n")?;
                    } else {
                        control.write_all(b"550 Rename failed\r\n")?;
                    }
                }
                "ABOR" => control.write_all(b"226 Aborted\r\n")?,
                "QUIT" => {
                    control.write_all(b"221 Goodbye\r\n")?;
                    break;
                }
                _ => control.write_all(b"502 Command not implemented\r\n")?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rscommander_remote_{}_{}_{}",
            tag,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn remote_path_helpers_normalize_and_guard_traversal() {
        assert_eq!(normalize_remote_path(""), "/");
        assert_eq!(normalize_remote_path("/a/b/../c/"), "/a/c");
        assert_eq!(normalize_remote_path("\\foo\\bar\\"), "/foo/bar");
        assert_eq!(join_remote_path("/", "docs"), "/docs");
        assert_eq!(join_remote_path("/docs", "a.txt"), "/docs/a.txt");
        assert_eq!(parent_remote_path("/"), None);
        assert_eq!(parent_remote_path("/docs"), Some("/".to_string()));
        assert_eq!(parent_remote_path("/docs/sub"), Some("/docs".to_string()));
        assert_eq!(remote_file_name("/docs/a.txt"), "a.txt");

        assert!(validate_remote_segment("report.txt").is_ok());
        assert!(validate_remote_segment("..").is_err());
        assert!(validate_remote_segment("a/b").is_err());
        assert!(validate_remote_segment("a\\b").is_err());
        assert!(validate_remote_segment("bad\r\nQUIT").is_err());
    }

    #[test]
    fn credentials_debug_redacts_password() {
        let creds = RemoteCredentials {
            password: "super-secret-value".to_string(),
        };
        let rendered = format!("{:?}", creds);
        assert!(!rendered.contains("super-secret-value"));
        assert!(rendered.contains("redacted"));
    }

    #[test]
    fn sftp_requires_trusted_host_key_before_login() {
        let connect = |spec: &RemoteConnectionSpec| match RemoteSession::connect(spec.clone()) {
            Ok(_) => panic!("mock server rejects every login"),
            Err(err) => err,
        };
        let spec = mock_ssh::start(1);
        let err = connect(&spec);
        let unknown = unknown_host_key(&err).expect("unknown host key").clone();
        assert!(!unknown.other_key_recorded);
        assert_eq!(
            unknown.fingerprint(),
            mock_ssh::host_key(1)
                .public_key()
                .fingerprint(HashAlg::Sha256)
                .to_string()
        );

        // 信任後通過金鑰核對，進展到登入階段才被拒絕。
        trust_host_key(&unknown).unwrap();
        let err = connect(&spec);
        assert!(unknown_host_key(&err).is_none());
        assert_eq!(err.to_string(), tr!("SFTP authentication failed."));

        // 紀錄的是別把金鑰：拒絕，且不提供信任選項。
        let spec = mock_ssh::start(2);
        trust_host_key(&UnknownHostKey {
            port: spec.profile.port,
            ..unknown
        })
        .unwrap();
        let err = connect(&spec);
        assert!(unknown_host_key(&err).is_none());
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("SHA256:"), "{err}");
    }

    #[test]
    fn host_key_accepts_any_recorded_match_and_flags_other_types() {
        let keys = [1, 2, 3].map(|seed| mock_ssh::host_key(seed).public_key().clone());
        assert!(verify_host_key("h", 22, &keys[1], &keys[..2]).is_ok());
        let err = verify_host_key("h", 22, &keys[2], &keys[..2]).unwrap_err();
        assert!(unknown_host_key(&err).is_none());

        let ecdsa = russh::keys::parse_public_key_base64(
            "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBGsX0fLhLEJH+Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT+NC4v4af5uO5+tKfA+eFivOM1drMV7Oy7ZAaDe/UfU=",
        )
        .unwrap();
        let err = verify_host_key("h", 22, &keys[0], &[ecdsa]).unwrap_err();
        assert!(unknown_host_key(&err).unwrap().other_key_recorded);
    }

    #[test]
    fn interrupted_download_resumes_and_keeps_existing_file() {
        let remote_root = temp_dir("ftp_resume_srv");
        let local_root = temp_dir("ftp_resume_local");
        let body: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
        for name in ["flaky.bin", "norest.bin"] {
            fs::write(remote_root.join(name), &body).unwrap();
            fs::write(local_root.join(name), b"keep me").unwrap();
        }
        let server = mock_ftp::MockFtpServer::start(remote_root.clone());
        let spec = server.spec();
        let item = |name: &str, size: usize| RemoteItem {
            remote_path: format!("/{name}"),
            name: name.to_string(),
            is_dir: false,
            size: size as u64,
            modified: None,
        };
        let cancel = AtomicBool::new(false);
        let download = |item: &RemoteItem, cancel: &AtomicBool| {
            let mut last = 0;
            let result = download_controlled(
                &spec,
                std::slice::from_ref(item),
                &local_root,
                &ConflictPolicy::Overwrite,
                cancel,
                |p| last = p.bytes_done,
            );
            (result, last)
        };
        let partial = |item: &RemoteItem| {
            let endpoint = spec.profile.endpoint_label();
            let part = PartialDownload::new(&endpoint, &item.remote_path, item.size, None);
            local_root.join(part.file_name)
        };

        // 中斷：原檔不變，留下前半段。
        let flaky = item("flaky.bin", body.len());
        assert!(download(&flaky, &cancel).0.is_err());
        assert_eq!(fs::read(local_root.join("flaky.bin")).unwrap(), b"keep me");
        assert_eq!(fs::read(partial(&flaky)).unwrap(), &body[..150_000]);

        // 遠端檔案大小不同時不會接續舊的暫存檔。
        assert_ne!(partial(&flaky), partial(&item("flaky.bin", 5)));

        // 接續：伺服器只有在 REST 後才會送完整個檔案。
        let (result, bytes_done) = download(&flaky, &cancel);
        assert_eq!(result.unwrap().copied_files, 1);
        assert_eq!(bytes_done, body.len() as u64);
        assert_eq!(fs::read(local_root.join("flaky.bin")).unwrap(), body);
        assert!(!partial(&flaky).exists());

        // 伺服器拒絕 REST：從頭下載，不混入舊內容。
        let norest = item("norest.bin", body.len());
        fs::write(partial(&norest), b"stale").unwrap();
        let (result, bytes_done) = download(&norest, &cancel);
        assert_eq!(result.unwrap().copied_files, 1);
        assert_eq!(bytes_done, body.len() as u64);
        assert_eq!(fs::read(local_root.join("norest.bin")).unwrap(), body);

        // 同一個檔案正在下載時拒絕第二個下載，也不動到暫存檔。
        let lock = File::create(partial(&norest)).unwrap();
        lock.lock().unwrap();
        assert!(download(&norest, &cancel).0.is_err());
        assert!(partial(&norest).exists());
        drop(lock);
        fs::remove_file(partial(&norest)).unwrap();

        // 下載途中取消：刪除暫存檔並保留原檔。
        fs::write(local_root.join("norest.bin"), b"keep me").unwrap();
        let stop = AtomicBool::new(false);
        let result = download_controlled(
            &spec,
            std::slice::from_ref(&norest),
            &local_root,
            &ConflictPolicy::Overwrite,
            &stop,
            |p| stop.store(p.bytes_done > 0, Ordering::Relaxed),
        );
        assert!(matches!(result, Err(OpError::Cancelled(_))));
        assert_eq!(fs::read(local_root.join("norest.bin")).unwrap(), b"keep me");
        assert_eq!(fs::read_dir(&local_root).unwrap().count(), 2);
        let _ = fs::remove_dir_all(&remote_root);
        let _ = fs::remove_dir_all(&local_root);
    }

    #[test]
    fn interrupted_upload_resumes_and_keeps_remote_file() {
        let remote_root = temp_dir("ftp_upload_srv");
        let local_root = temp_dir("ftp_upload_local");
        let source = local_root.join("app.bin");
        let body: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
        fs::write(&source, &body).unwrap();
        let dirs = [
            "flaky",
            "flakynorest",
            "nocreate",
            "norename",
            "noreplace",
            "cancel",
        ];
        for dir in dirs {
            fs::create_dir(remote_root.join(dir)).unwrap();
            fs::write(remote_root.join(dir).join("app.bin"), b"keep me").unwrap();
        }
        let server = mock_ftp::MockFtpServer::start(remote_root.clone());
        let spec = server.spec();
        let upload = |dir: &str, cancel: &AtomicBool, cancel_midway: bool| {
            let mut last = 0;
            let result = upload_controlled(
                &spec,
                std::slice::from_ref(&source),
                &format!("/{dir}"),
                true,
                cancel,
                |p| {
                    last = p.bytes_done;
                    if cancel_midway && last > 0 {
                        cancel.store(true, Ordering::Relaxed);
                    }
                },
            );
            (result, last)
        };
        let remote = |dir: &str| fs::read(remote_root.join(dir).join("app.bin")).unwrap();
        let files = |dir: &str| fs::read_dir(remote_root.join(dir)).unwrap().count();
        let run = AtomicBool::new(false);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let target = remote_root.join("flaky/app.bin");
            fs::set_permissions(target, fs::Permissions::from_mode(0o750)).unwrap();
        }
        // 中斷：遠端原檔不變；再次上傳時接續（伺服器只有在 REST 後才會收完）。
        let err = upload("flaky", &run, false).0.unwrap_err().into_io();
        assert!(err.to_string().contains("resume"), "{err}");
        assert_eq!((remote("flaky"), files("flaky")), (b"keep me".to_vec(), 2));
        let (result, bytes_done) = upload("flaky", &run, false);
        assert_eq!(result.unwrap().copied_bytes, body.len() as u64);
        assert_eq!(bytes_done, body.len() as u64);
        assert!(remote("flaky") == body && files("flaky") == 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = fs::metadata(remote_root.join("flaky/app.bin")).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o750);
        }

        // 拒絕續傳的伺服器：從頭上傳，不會把後半段寫到開頭。
        assert!(upload("flakynorest", &run, false).0.is_err());
        assert!(upload("flakynorest", &run, false).0.is_err());
        assert_eq!(remote("flakynorest"), b"keep me");

        // 不允許建立暫存檔、改名或改名覆寫的伺服器仍可上傳，且不留下暫存檔。
        for dir in ["nocreate", "norename", "noreplace"] {
            let (result, bytes_done) = upload(dir, &run, false);
            assert_eq!(result.unwrap().copied_files, 1, "{dir}");
            assert_eq!(bytes_done, body.len() as u64, "{dir}");
            assert!(remote(dir) == body && files(dir) == 1, "{dir}");
        }

        // 取消：刪除暫存檔並保留原檔。
        let result = upload("cancel", &AtomicBool::new(false), true).0;
        assert!(matches!(result, Err(OpError::Cancelled(_))));
        assert_eq!(
            (remote("cancel"), files("cancel")),
            (b"keep me".to_vec(), 1)
        );
        let _ = fs::remove_dir_all(&remote_root);
        let _ = fs::remove_dir_all(&local_root);
    }

    #[test]
    fn stale_partial_requires_exact_name_and_reliable_old_date() {
        const DAY: u64 = 86_400;
        let now = UNIX_EPOCH + Duration::from_secs(20_000 * DAY);
        let stale = |name: &str, modified: Option<SystemTime>| {
            let entry = FileEntry {
                name: name.to_string(),
                path: PathBuf::from(name),
                kind: EntryKind::File,
                size: 1,
                modified,
                attributes: 0,
                extension: String::new(),
            };
            is_stale_partial(&entry, now)
        };
        let ago = |days: u64| Some(now - Duration::from_secs(days * DAY));
        let name = "rscmd-part-0123456789abcdef";
        assert!(stale(name, ago(7)) && stale(name, ago(200)) && stale(name, ago(400)));
        // 太新、未來、未知，或可能是跨年誤判的日期。
        assert!(!stale(name, ago(6)) && !stale(name, ago(365)));
        assert!(!stale(name, Some(now + Duration::from_secs(DAY))));
        assert!(!stale(name, None) && !stale(name, Some(UNIX_EPOCH)));
        for other in [
            "rscmd-part-0123456789abcdef-old",
            "rscmd-part-notes.txt",
            "rscmd-part-0123456789ABCDEF",
            "my-rscmd-part-0123456789abcdef",
        ] {
            assert!(!stale(other, ago(30)), "{other}");
        }
    }

    #[test]
    fn finished_upload_removes_abandoned_partials() {
        let remote_root = temp_dir("ftp_stale_srv");
        let local_root = temp_dir("ftp_stale_local");
        fs::create_dir_all(remote_root.join("dir")).unwrap();
        fs::create_dir_all(remote_root.join("other")).unwrap();
        fs::create_dir_all(local_root.join("dir")).unwrap();
        fs::write(local_root.join("dir/new.txt"), b"new").unwrap();
        let old = "rscmd-part-0123456789abcdef";
        let recent = "rscmd-part-fedcba9876543210";
        let backup = "rscmd-part-0123456789abcdef-old";
        for dir in ["", "dir", "other"] {
            for name in [old, recent, backup] {
                let file = File::create(remote_root.join(dir).join(name)).unwrap();
                if name != recent {
                    let time = SystemTime::now() - Duration::from_secs(30 * 86_400);
                    file.set_modified(time).unwrap();
                }
            }
        }
        let server = mock_ftp::MockFtpServer::start(remote_root.clone());
        let upload = |cancelled: bool| {
            let sources = [local_root.join("dir")];
            let cancel = AtomicBool::new(cancelled);
            upload_controlled(&server.spec(), &sources, "/", true, &cancel, |_| {})
        };
        let exists = |path: &str| remote_root.join(path).exists();

        // 取消的作業不清理。
        assert!(upload(true).is_err());
        assert!(exists(old));

        assert_eq!(upload(false).unwrap().copied_files, 1);
        for dir in ["", "dir/"] {
            assert!(!exists(&format!("{dir}{old}")), "{dir}");
            assert!(exists(&format!("{dir}{recent}")), "{dir}");
            assert!(exists(&format!("{dir}{backup}")), "{dir}");
        }
        // 沒有上傳到的資料夾不動。
        assert!(exists(&format!("other/{old}")) && exists("dir/new.txt"));
        let _ = fs::remove_dir_all(&remote_root);
        let _ = fs::remove_dir_all(&local_root);
    }

    #[test]
    fn upload_without_overwrite_skips_existing_remote_files() {
        let remote_root = temp_dir("ftp_skip_srv");
        let local_root = temp_dir("ftp_skip_local");
        for root in [&remote_root, &local_root] {
            fs::create_dir_all(root.join("dir")).unwrap();
        }
        fs::write(remote_root.join("a.txt"), b"remote").unwrap();
        fs::write(remote_root.join("dir/b.txt"), b"remote").unwrap();
        for name in ["a.txt", "dir/b.txt", "dir/new.txt"] {
            fs::write(local_root.join(name), b"local").unwrap();
        }
        let server = mock_ftp::MockFtpServer::start(remote_root.clone());
        let sources = [local_root.join("a.txt"), local_root.join("dir")];
        let cancel = AtomicBool::new(false);
        let report =
            upload_controlled(&server.spec(), &sources, "/", false, &cancel, |_| {}).unwrap();
        assert_eq!((report.copied_files, report.skipped), (1, 2));
        assert_eq!(fs::read(remote_root.join("a.txt")).unwrap(), b"remote");
        assert_eq!(fs::read(remote_root.join("dir/b.txt")).unwrap(), b"remote");
        assert_eq!(fs::read(remote_root.join("dir/new.txt")).unwrap(), b"local");
        let _ = fs::remove_dir_all(&remote_root);
        let _ = fs::remove_dir_all(&local_root);
    }

    #[test]
    fn ftp_session_lists_transfers_mutates_and_deletes_end_to_end() {
        let remote_root = temp_dir("ftp_srv");
        let local_root = temp_dir("ftp_local");
        fs::write(remote_root.join("hello.txt"), b"hello remote world").unwrap();
        fs::create_dir_all(remote_root.join("sub")).unwrap();
        fs::write(remote_root.join("sub/nested.bin"), vec![42u8; 4096]).unwrap();

        let server = mock_ftp::MockFtpServer::start(remote_root.clone());
        let spec = server.spec();

        let (session, initial_dir) = RemoteSession::connect(spec.clone()).unwrap();
        assert_eq!(initial_dir, "/");

        let entries = session.list_dir("/").unwrap();
        assert!(entries.iter().any(|e| e.name == "hello.txt" && !e.is_dir()));
        assert!(entries.iter().any(|e| e.name == "sub" && e.is_dir()));

        // 讀取檔案前綴（供 Lister 預覽）。
        let prefix = session.read_file_prefix("/hello.txt", 5).unwrap();
        assert_eq!(prefix, b"hello");

        // 建立資料夾與改名。
        session.mkdir("/created").unwrap();
        assert!(remote_root.join("created").is_dir());
        session.rename("/created", "/renamed").unwrap();
        assert!(remote_root.join("renamed").is_dir());

        // 下載檔案與整個子資料夾。
        let cancel = AtomicBool::new(false);
        let dl_items = vec![
            RemoteItem {
                remote_path: "/hello.txt".to_string(),
                name: "hello.txt".to_string(),
                is_dir: false,
                size: 18,
                modified: None,
            },
            RemoteItem {
                remote_path: "/sub".to_string(),
                name: "sub".to_string(),
                is_dir: true,
                size: 0,
                modified: None,
            },
        ];
        let dl_report = download_controlled(
            &spec,
            &dl_items,
            &local_root,
            &ConflictPolicy::Overwrite,
            &cancel,
            |_| {},
        )
        .unwrap();
        assert_eq!(dl_report.copied_files, 2);
        assert_eq!(
            fs::read(local_root.join("hello.txt")).unwrap(),
            b"hello remote world"
        );
        assert_eq!(
            fs::read(local_root.join("sub/nested.bin")).unwrap(),
            vec![42u8; 4096]
        );

        // 上傳本機檔案與資料夾至遠端。
        let up_dir = local_root.join("upload_dir");
        fs::create_dir_all(&up_dir).unwrap();
        fs::write(up_dir.join("up.txt"), b"uploaded content").unwrap();
        let up_report =
            upload_controlled(&spec, &[up_dir], "/renamed", true, &cancel, |_| {}).unwrap();
        assert_eq!(up_report.copied_files, 1);
        assert_eq!(
            fs::read(remote_root.join("renamed/upload_dir/up.txt")).unwrap(),
            b"uploaded content"
        );

        // 遞迴刪除遠端資料夾。
        let del_report = delete_remote_controlled(
            &spec,
            &[RemoteItem {
                remote_path: "/renamed".to_string(),
                name: "renamed".to_string(),
                is_dir: true,
                size: 0,
                modified: None,
            }],
            &cancel,
            |_| {},
        )
        .unwrap();
        assert_eq!(del_report.removed, 3);
        assert!(!remote_root.join("renamed").exists());

        session.disconnect();
        let _ = fs::remove_dir_all(&remote_root);
        let _ = fs::remove_dir_all(&local_root);
    }

    #[test]
    fn smb_protocol_metadata_validation_and_share_path_guards() {
        assert_eq!(RemoteProtocol::Smb.code(), "smb");
        assert_eq!(RemoteProtocol::from_code("SMB"), RemoteProtocol::Smb);
        assert_eq!(RemoteProtocol::Smb.label(), "SMB");
        assert_eq!(RemoteProtocol::Smb.default_port(), 445);

        let guest = RemoteProfile {
            name: "NAS".to_string(),
            protocol: RemoteProtocol::Smb,
            host: "192.168.1.10".to_string(),
            port: 445,
            username: String::new(),
            remote_dir: "/docs".to_string(),
            key_path: String::new(),
            accept_invalid_certs: false,
        };
        assert!(guest.validate().is_ok());
        assert_eq!(guest.endpoint_label(), "smb://192.168.1.10");

        let custom = RemoteProfile {
            port: 1445,
            username: "alice".to_string(),
            ..guest
        };
        assert_eq!(custom.endpoint_label(), "smb://alice@192.168.1.10:1445");

        assert!(require_smb_share_path("/").is_err());
        assert!(require_smb_share_path("/docs").is_err());
        assert_eq!(
            require_smb_share_path("/docs/sub/file.txt").unwrap(),
            ("docs".to_string(), "sub/file.txt".to_string())
        );
    }
}
