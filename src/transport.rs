//! Local-only connections: a Unix socket in a private directory, or (on Windows, and
//! where a socket path would be too long) loopback TCP guarded by a random token that
//! only this user can read.
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub enum Stream {
    #[cfg(unix)]
    Unix(UnixStream),
    Tcp(TcpStream),
}

pub struct Listener {
    inner: Inner,
    file: PathBuf,
}

enum Inner {
    #[cfg(unix)]
    Unix(UnixListener),
    Tcp(TcpListener, Tokens),
}

/// What both sides read from a file of this user, and nobody else can know.
#[derive(Clone, Default)]
struct Tokens {
    client: String,
    server: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    #[cfg(unix)]
    Unix,
    Tcp,
}

#[cfg(unix)]
const UNIX_FILE: &str = "server.sock";
const TCP_FILE: &str = "server.addr";
const LOCK_FILE: &str = "server.lock";
const TOKEN_LEN: usize = 64;
/// Time a connection has to present its token, and the server to answer with its own.
const PATIENCE: Duration = Duration::from_secs(1);
const ANSWER: Duration = Duration::from_secs(5);
/// Socket paths are limited to about 104 bytes on macOS and 108 on Linux.
#[cfg(unix)]
const MAX_SOCKET_PATH: usize = 100;

/// The transport for a runtime directory. `SNG_TRANSPORT=tcp` forces TCP.
pub fn default_kind(dir: &Path) -> Kind {
    #[cfg(unix)]
    if std::env::var("SNG_TRANSPORT").as_deref() != Ok("tcp") && dir.join(UNIX_FILE).as_os_str().len() <= MAX_SOCKET_PATH {
        return Kind::Unix;
    }
    let _ = dir;
    Kind::Tcp
}

/// Starts listening, replacing whatever a dead server left behind. The caller makes sure
/// no live server owns `dir`.
pub fn bind(dir: &Path, kind: Kind) -> io::Result<Listener> {
    create_private_dir(dir)?;
    remove_endpoints(dir);
    match kind {
        #[cfg(unix)]
        Kind::Unix => {
            let file = dir.join(UNIX_FILE);
            Ok(Listener { inner: Inner::Unix(UnixListener::bind(&file)?), file })
        }
        Kind::Tcp => {
            let l = TcpListener::bind(("127.0.0.1", 0))?;
            let tokens = Tokens { client: token()?, server: token()? };
            let file = dir.join(TCP_FILE);
            write_private(&file, format!("{} {} {}", l.local_addr()?, tokens.client, tokens.server).as_bytes())?;
            Ok(Listener { inner: Inner::Tcp(l, tokens), file })
        }
    }
}

fn token() -> io::Result<String> {
    let mut raw = [0u8; TOKEN_LEN / 2];
    getrandom::fill(&mut raw).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

/// Connects to the server of `dir`, if one is alive.
pub fn connect(dir: &Path) -> io::Result<Stream> {
    #[cfg(unix)]
    if let Ok(s) = UnixStream::connect(dir.join(UNIX_FILE)) {
        return Ok(Stream::Unix(s));
    }
    let text = std::fs::read_to_string(dir.join(TCP_FILE))?;
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "malformed server.addr");
    let mut words = text.split_whitespace();
    let addr: std::net::SocketAddr = words.next().and_then(|a| a.parse().ok()).ok_or_else(bad)?;
    let token = words.next().ok_or_else(bad)?;
    if !addr.ip().is_loopback() {
        return Err(bad());
    }
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    s.set_nodelay(true)?;
    s.write_all(token.as_bytes())?;
    // The address may be that of a server that crashed, and the port somebody else's by now.
    // Servers before 0.2.0 have no token of their own; they have to be told to stop.
    if let Some(theirs) = words.next() {
        authenticate(&mut s, theirs, ANSWER)?;
    }
    Ok(Stream::Tcp(s))
}

pub fn remove_endpoints(dir: &Path) {
    #[cfg(unix)]
    let _ = std::fs::remove_file(dir.join(UNIX_FILE));
    let _ = std::fs::remove_file(dir.join(TCP_FILE));
}

pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Writes a file only this user can read. On Windows the user profile's ACL does that.
pub fn write_private(file: &Path, data: &[u8]) -> io::Result<()> {
    let _ = std::fs::remove_file(file);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(file)?.write_all(data)
}

impl Listener {
    /// The next connection, not yet checked.
    pub fn accept(&self) -> io::Result<Incoming> {
        match &self.inner {
            #[cfg(unix)]
            Inner::Unix(l) => l.accept().map(|(s, _)| Incoming { stream: Stream::Unix(s), tokens: Tokens::default() }),
            Inner::Tcp(l, tokens) => l.accept().map(|(s, _)| Incoming { stream: Stream::Tcp(s), tokens: tokens.clone() }),
        }
    }
}

/// A connection that has yet to prove that it belongs to this user.
pub struct Incoming {
    stream: Stream,
    tokens: Tokens,
}

impl Incoming {
    /// May take a moment; do not hold up other connections with it.
    pub fn verify(mut self) -> io::Result<Stream> {
        // The directory of a Unix socket has already kept everyone else out.
        #[allow(irrefutable_let_patterns)]
        if let Stream::Tcp(s) = &mut self.stream {
            if let Err(e) = authenticate(s, &self.tokens.client, PATIENCE).and_then(|_| s.write_all(self.tokens.server.as_bytes())) {
                self.stream.close();
                return Err(e);
            }
        }
        Ok(self.stream)
    }
}

/// Whether a server owns `dir`.
///
/// A running server holds this lock whatever happens to it, and only then. An address
/// that answers proves nothing: after a crash the port may belong to another program.
pub fn alive(dir: &Path) -> bool {
    std::fs::OpenOptions::new().write(true).open(dir.join(LOCK_FILE)).is_ok_and(|f| f.try_lock().is_err())
}

/// Becomes the server of `dir`; the file has to be kept for as long as that lasts.
pub fn claim(dir: &Path) -> io::Result<Option<std::fs::File>> {
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(LOCK_FILE))?;
    Ok(f.try_lock().is_ok().then_some(f))
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

/// Waits for the other side to present `token`.
fn authenticate(s: &mut TcpStream, token: &str, patience: Duration) -> io::Result<()> {
    s.set_nodelay(true)?;
    let start = std::time::Instant::now();
    let mut got = [0u8; TOKEN_LEN];
    let mut n = 0;
    while n < TOKEN_LEN {
        let left = patience.checked_sub(start.elapsed()).filter(|d| !d.is_zero()).ok_or(io::ErrorKind::TimedOut)?;
        s.set_read_timeout(Some(left))?;
        match s.read(&mut got[n..])? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            k => n += k,
        }
    }
    s.set_read_timeout(None)?;
    let diff = got.iter().zip(token.as_bytes()).fold(0, |d, (a, b)| d | (a ^ b));
    if diff == 0 && token.len() == TOKEN_LEN {
        Ok(())
    } else {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

impl Stream {
    pub fn try_clone(&self) -> io::Result<Stream> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.try_clone().map(Stream::Unix),
            Stream::Tcp(s) => s.try_clone().map(Stream::Tcp),
        }
    }

    /// Hangs up; a read blocked in another thread returns.
    pub fn close(&self) {
        let _ = match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.shutdown(Shutdown::Both),
            Stream::Tcp(s) => s.shutdown(Shutdown::Both),
        };
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.set_read_timeout(t),
            Stream::Tcp(s) => s.set_read_timeout(t),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.read(buf),
            Stream::Tcp(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.write(buf),
            Stream::Tcp(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn echo_once(l: Listener) -> thread::JoinHandle<Listener> {
        thread::spawn(move || {
            let mut s = l.accept().unwrap().verify().unwrap();
            let mut b = [0u8; 5];
            s.read_exact(&mut b).unwrap();
            s.write_all(&b).unwrap();
            l
        })
    }

    fn roundtrip(kind: Kind) {
        let dir = tempfile::tempdir().unwrap();
        let t = echo_once(bind(dir.path(), kind).unwrap());
        let mut s = connect(dir.path()).unwrap();
        s.write_all(b"hello").unwrap();
        let mut b = [0u8; 5];
        s.try_clone().unwrap().read_exact(&mut b).unwrap();
        assert_eq!(&b, b"hello");
        drop(t.join().unwrap());
        assert!(connect(dir.path()).is_err(), "nothing answers once the listener is gone");
    }

    #[cfg(unix)]
    #[test]
    fn unix_roundtrip() {
        roundtrip(Kind::Unix);
    }

    #[test]
    fn tcp_roundtrip() {
        roundtrip(Kind::Tcp);
    }

    #[test]
    fn tcp_rejects_bad_token() {
        let dir = tempfile::tempdir().unwrap();
        let l = bind(dir.path(), Kind::Tcp).unwrap();
        let file = dir.path().join(TCP_FILE);
        let text = std::fs::read_to_string(&file).unwrap();
        let words: Vec<&str> = text.split(' ').collect();
        let bad: String = words[1].chars().map(|c| if c == '0' { '1' } else { '0' }).collect();
        std::fs::write(&file, format!("{} {bad} {}", words[0], words[2])).unwrap();
        let server = thread::spawn(move || {
            assert!(l.accept().unwrap().verify().is_err());
            let mut s = l.accept().unwrap().verify().unwrap();
            s.write_all(b"hi").unwrap();
            l
        });
        assert!(connect(dir.path()).is_err(), "the intruder is hung up on");
        std::fs::write(&file, &text).unwrap();
        let mut friend = connect(dir.path()).unwrap();
        let mut b = [0u8; 2];
        friend.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"hi");
        server.join().unwrap();
    }

    #[test]
    fn whoever_took_the_port_is_not_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let stranger = TcpListener::bind("127.0.0.1:0").unwrap();
        std::fs::write(dir.path().join(TCP_FILE), format!("{} {} {}", stranger.local_addr().unwrap(), token().unwrap(), token().unwrap())).unwrap();
        let t = thread::spawn(move || {
            let mut s = stranger.accept().unwrap().0;
            s.write_all(&[b'0'; 2 * TOKEN_LEN]).unwrap();
            let mut got = Vec::new();
            let _ = s.read_to_end(&mut got);
            got.len()
        });
        assert!(connect(dir.path()).is_err());
        assert!(t.join().unwrap() <= TOKEN_LEN, "it is told nothing but the old token");
    }

    #[test]
    fn a_server_without_a_token_of_its_own_can_be_reached() {
        let dir = tempfile::tempdir().unwrap();
        let old = TcpListener::bind("127.0.0.1:0").unwrap();
        std::fs::write(dir.path().join(TCP_FILE), format!("{} {}", old.local_addr().unwrap(), token().unwrap())).unwrap();
        connect(dir.path()).unwrap();
    }

    #[test]
    fn a_silent_connection_is_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let l = bind(dir.path(), Kind::Tcp).unwrap();
        let text = std::fs::read_to_string(dir.path().join(TCP_FILE)).unwrap();
        let mut slow = TcpStream::connect(text.split_once(' ').unwrap().0).unwrap();
        let t = thread::spawn(move || {
            // One byte at a time must not reset the clock.
            for _ in 0..40 {
                if slow.write_all(b"0").is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
        let start = std::time::Instant::now();
        assert!(l.accept().unwrap().verify().is_err());
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
        t.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn endpoint_is_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("run");
        let _l = bind(&sub, Kind::Tcp).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&sub), 0o700);
        assert_eq!(mode(&sub.join(TCP_FILE)), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_long_directory_falls_back_to_tcp() {
        assert_eq!(default_kind(Path::new("/tmp/x")), Kind::Unix);
        assert_eq!(default_kind(Path::new(&format!("/{}", "x".repeat(120)))), Kind::Tcp);
    }
}
