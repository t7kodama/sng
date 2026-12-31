//! Reaching the server, and starting it when there is none.
use crate::lang::{self, say, tr};
use crate::proto::*;
use crate::transport::{self, Stream};
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct Conn {
    pub stream: Stream,
}

impl Conn {
    /// Connects to a running server.
    pub fn open(dir: &Path) -> Result<Conn> {
        if !transport::alive(dir) {
            bail!(tr("nothing is running; start with `sng`", "何も動いていません。`sng` で始めます"));
        }
        let stream = transport::connect(dir).context(tr("the sng server does not answer", "sng のサーバーが応答しません"))?;
        let mut c = Conn { stream };
        c.stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        match c.request(ClientMsg::Hello { version: VERSION })? {
            ServerMsg::Welcome { .. } => {}
            m => bail!("unexpected greeting: {m:?}"),
        }
        c.stream.set_read_timeout(None)?;
        Ok(c)
    }

    /// Connects, starting the server first if needed.
    pub fn open_or_start(dir: &Path) -> Result<Conn> {
        let (d, log) = (dir.display(), dir.join("server.log"));
        let log = log.display();
        transport::create_private_dir(dir).with_context(|| say!("cannot use {d}", "{d} を使えません"))?;
        if !transport::alive(dir) {
            start_server(dir)?;
        }
        let start = Instant::now();
        loop {
            if transport::alive(dir) && transport::connect(dir).is_ok() {
                return Conn::open(dir);
            }
            if start.elapsed() > Duration::from_secs(8) {
                bail!(say!("the server did not start; see {log}", "サーバーが起動しません。{log} を見てください"));
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Tells the server the language of this screen. That needs a connection of its own,
    /// because a server that does not know the message hangs up.
    pub fn announce_language(dir: &Path) {
        let _ = Conn::open(dir).and_then(|mut c| {
            c.send(&ClientMsg::Language { japanese: lang::is_japanese() })?;
            c.request(ClientMsg::List) // has been heard once this is answered
        });
    }

    pub fn send(&mut self, m: &ClientMsg) -> Result<()> {
        Ok(write_msg(&mut self.stream, m)?)
    }

    /// Sends a message and waits for its answer. Only for connections that are not attached.
    pub fn request(&mut self, m: ClientMsg) -> Result<ServerMsg> {
        self.send(&m)?;
        match read_msg(&mut self.stream)? {
            Some(ServerMsg::Error(e)) => bail!(e),
            Some(m) => Ok(m),
            None => bail!(tr("the server hung up", "サーバーが接続を切りました")),
        }
    }
}

fn start_server(dir: &Path) -> Result<()> {
    let log = std::fs::File::create(dir.join("server.log"))?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("server").env("SNG_DIR", dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    detach(&mut cmd);
    cmd.spawn().context(tr("cannot start the server", "サーバーを起動できません"))?;
    Ok(())
}

/// Cuts the server loose from this terminal, so closing it does not take the agents down.
#[cfg(unix)]
fn detach(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
}

#[cfg(windows)]
fn detach(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
    // Children inherit every handle marked for it, whatever their own streams are. With
    // our output piped somewhere, the server would keep that pipe open for good.
    for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        unsafe { SetHandleInformation(GetStdHandle(h), HANDLE_FLAG_INHERIT, 0) };
    }
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
}
