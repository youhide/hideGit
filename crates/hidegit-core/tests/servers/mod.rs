//! An SSH and an HTTP server on this machine, with keys and passwords made for the
//! test, for what a remote on a local path does not show.
//!
//! `~/.ssh` is never read: every client gets a configuration of its own. A test
//! that needs a program that is not here says so and passes.

#![allow(dead_code, reason = "not every test needs all of it")]

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What gets in at `/auth/`.
pub const USER: &str = "ana";
pub const PASSWORD: &str = "s3cret-pw";

/// A folder with a bare repository to serve, `far.git`, and a clone of it, `here`.
pub struct Place {
    dir: tempfile::TempDir,
}

impl Place {
    pub fn new() -> Self {
        let place = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(place.path().join("home")).unwrap();
        place.sh(
            "git init -q --bare -b main far.git && git -C far.git config http.receivepack true
             git init -q -b main here && cd here
             git config user.name T && git config user.email t@example.invalid
             git config credential.helper ''
             echo 1 > f && git add . && git commit -qm first && git push -q ../far.git main",
        );
        place
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn here(&self) -> PathBuf {
        self.path().join("here")
    }

    /// Gives the server a hook.
    pub fn hook(&self, name: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt as _;

        let path = self.path().join("far.git/hooks").join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Runs a script in the folder that holds both.
    pub fn sh(&self, script: &str) -> String {
        let out = Command::new("sh")
            .args(["-ec", script])
            .current_dir(self.path())
            .env("HOME", self.path().join("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{script}\n{said}");
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
    }
}

/// `git http-backend` behind a few folders that each go wrong in their own way.
///
/// - `/open/`: nothing asked.
/// - `/auth/`: a name and a password.
/// - `/refuses/`: 403 and a reason.
/// - `/slow/`: sends a pack a little at a time, for a minute.
/// - `/drops/`: hangs up in the middle of a pack.
/// - `/hangs/`: takes the question and never answers.
pub struct Http {
    pub port: u16,
    pub seen: Arc<Mutex<Vec<Request>>>,
}

#[derive(Debug, Clone)]
pub struct Request {
    /// `METHOD path`.
    pub line: String,
    /// Whether it came with a name and a password.
    pub signed: bool,
}

impl Http {
    pub fn serving(root: &Path) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (root, log) = (root.to_path_buf(), Arc::clone(&seen));
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let (root, log) = (root.clone(), Arc::clone(&log));
                std::thread::spawn(move || {
                    let _ = answer(client, &root, &log);
                });
            }
        });
        Self { port, seen }
    }

    pub fn url(&self, folder: &str) -> String {
        format!("http://127.0.0.1:{}/{folder}/far.git", self.port)
    }
}

/// One request on one connection.
fn answer(mut client: TcpStream, root: &Path, log: &Mutex<Vec<Request>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(client.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut words = line.split_whitespace();
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or("/"));
    let (method, target) = (method.to_owned(), target.to_owned());
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let Some((name, value)) = line.trim_end().split_once(": ") else {
            break;
        };
        headers.insert(name.to_ascii_lowercase(), value.to_owned());
    }
    let header = |name: &str| headers.get(name).cloned().unwrap_or_default();
    let mut body = vec![0; header("content-length").parse().unwrap_or(0)];
    reader.read_exact(&mut body)?;
    if header("transfer-encoding") == "chunked" {
        loop {
            let mut size = String::new();
            reader.read_line(&mut size)?;
            let mut chunk = vec![0; usize::from_str_radix(size.trim(), 16).unwrap_or(0) + 2];
            reader.read_exact(&mut chunk)?;
            if chunk.len() == 2 {
                break;
            }
            body.extend_from_slice(&chunk[..chunk.len() - 2]);
        }
    }

    let sent = header("authorization");
    log.lock().unwrap().push(Request {
        line: format!("{method} {target}"),
        signed: !sent.is_empty(),
    });
    let (_, rest) = target.split_at(1);
    let (folder, rest) = rest.split_once('/').unwrap_or((rest, ""));
    let mut reply = |status: &str, more: &str, body: &[u8]| {
        let length = body.len();
        write!(
            client,
            "HTTP/1.1 {status}\r\n{more}Content-Length: {length}\r\n"
        )?;
        write!(client, "Connection: close\r\n\r\n")?;
        client.write_all(body)
    };
    match folder {
        "hangs" => {
            std::thread::sleep(Duration::from_secs(120));
            return Ok(());
        }
        "auth" if sent != format!("Basic {}", base64(&format!("{USER}:{PASSWORD}"))) => {
            let ask = "WWW-Authenticate: Basic realm=\"far\"\r\n";
            return reply("401 Unauthorized", ask, b"");
        }
        "refuses" => {
            let plain = "Content-Type: text/plain\r\n";
            return reply("403 Forbidden", plain, b"You may not push here");
        }
        _ => {}
    }

    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut backend = Command::new("git")
        .arg("http-backend")
        .env("GIT_PROJECT_ROOT", root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("PATH_INFO", format!("/{path}"))
        .env("QUERY_STRING", query)
        .env("REQUEST_METHOD", &method)
        .env("CONTENT_TYPE", header("content-type"))
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("HTTP_CONTENT_ENCODING", header("content-encoding"))
        .env("GIT_PROTOCOL", header("git-protocol"))
        .env("REMOTE_USER", USER)
        .env("REMOTE_ADDR", "127.0.0.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = backend.stdin.take().unwrap();
    std::thread::spawn(move || stdin.write_all(&body));
    let out = backend.wait_with_output()?.stdout;
    let end = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(0);
    let head = String::from_utf8_lossy(&out[..end]).into_owned();
    let data = &out[(end + 4).min(out.len())..];
    let status = head.lines().find_map(|line| line.strip_prefix("Status: "));
    let status = status.unwrap_or("200 OK").to_owned();
    let more: String = (head.lines())
        .filter(|line| !line.starts_with("Status: "))
        .map(|line| format!("{line}\r\n"))
        .collect();
    // The pack, and not the list of branches before it.
    if data.len() < 20_000 || !matches!(folder, "slow" | "drops") {
        return reply(&status, &more, data);
    }
    write!(
        client,
        "HTTP/1.1 {status}\r\n{more}Content-Length: {}\r\n\r\n",
        data.len()
    )?;
    if folder == "drops" {
        client.write_all(&data[..data.len() / 2])?;
        return client.shutdown(Shutdown::Both);
    }
    for part in data.chunks(data.len() / 600 + 1) {
        client.write_all(part)?;
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn base64(text: &str) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for three in text.as_bytes().chunks(3) {
        let at = |i: usize| u32::from(three.get(i).copied().unwrap_or(0));
        let bits = at(0) << 16 | at(1) << 8 | at(2);
        for digit in 0..4 {
            if digit <= three.len() {
                let six = bits >> (18 - 6 * digit) & 63;
                out.push(char::from(DIGITS[six as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The passphrase of the key called `locked`.
pub const PASSPHRASE: &str = "open sesame";

/// An `sshd` that lets in the keys `plain` and `locked`, and not `stranger`.
pub struct Sshd {
    pub port: u16,
    dir: PathBuf,
    server: Child,
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

impl Sshd {
    /// `None` where there is no OpenSSH, or it does not start for this user.
    pub fn serving(place: &Place) -> Option<Self> {
        let program = ["/usr/sbin/sshd", "/usr/local/sbin/sshd", "/usr/bin/sshd"]
            .into_iter()
            .find(|path| Path::new(path).exists());
        let Some(program) = program else {
            eprintln!("skipped: there is no sshd here");
            return None;
        };
        let dir = place.path().join("ssh");
        std::fs::create_dir(&dir).unwrap();
        for (key, phrase) in [
            ("host", ""),
            ("other-host", ""),
            ("plain", ""),
            ("locked", PASSPHRASE),
            ("stranger", ""),
        ] {
            let made = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", phrase, "-f"])
                .arg(dir.join(key))
                .status();
            if !made.is_ok_and(|made| made.success()) {
                eprintln!("skipped: ssh-keygen makes no keys here");
                return None;
            }
        }
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        let let_in = read("plain.pub") + &read("locked.pub");
        std::fs::write(dir.join("authorized"), let_in).unwrap();
        // It cannot be told to choose a port, and one that is free now can be taken by
        // another test before it gets there.
        let started = (0..10).find_map(|_| Self::listening(program, &dir));
        let Some((port, server)) = started else {
            eprintln!("skipped: sshd does not start here:\n{}", read("log"));
            return None;
        };
        let sshd = Self { port, dir, server };
        sshd.knows("host");
        Some(sshd)
    }

    fn listening(program: &str, dir: &Path) -> Option<(u16, Child)> {
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let at = dir.display();
        let config = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {at}/host\n\
             AuthorizedKeysFile {at}/authorized\nStrictModes no\nUsePAM no\n\
             PasswordAuthentication no\nKbdInteractiveAuthentication no\n\
             PermitRootLogin yes\nPidFile none\n"
        );
        std::fs::write(dir.join("sshd.conf"), config).unwrap();
        let log = dir.join("log");
        let mut server = Command::new(program)
            .args(["-D", "-e", "-f"])
            .arg(dir.join("sshd.conf"))
            .stdin(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .ok()?;
        let end = Instant::now() + Duration::from_secs(10);
        // Somebody else may answer on that port, so it has to say so itself.
        while !std::fs::read_to_string(&log).is_ok_and(|said| said.contains("Server listening")) {
            if Instant::now() > end || server.try_wait().unwrap().is_some() {
                let _ = server.kill();
                let _ = server.wait();
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Some((port, server))
    }

    /// The key the client has on record for the server. None at all for "".
    pub fn knows(&self, key: &str) {
        let known = if key.is_empty() {
            String::new()
        } else {
            let key = std::fs::read_to_string(self.dir.join(format!("{key}.pub"))).unwrap();
            format!("[127.0.0.1]:{} {key}", self.port)
        };
        std::fs::write(self.dir.join("known"), known).unwrap();
    }

    /// The command that connects with `key`, and with nothing of the user's own.
    pub fn client(&self, key: &str) -> String {
        let at = self.dir.display();
        let config = self.dir.join(format!("client-{key}"));
        let settings = format!(
            "Host *\n  UserKnownHostsFile {at}/known\n  GlobalKnownHostsFile /dev/null\n  \
             IdentitiesOnly yes\n  IdentityFile {at}/{key}\n"
        );
        std::fs::write(&config, settings).unwrap();
        format!("ssh -F {}", config.display())
    }

    /// Where `far.git` is, for whoever runs this.
    pub fn url(&self, place: &Place) -> String {
        let user = place.sh("id -un");
        let path = place.path().join("far.git");
        format!("ssh://{user}@127.0.0.1:{}{}", self.port, path.display())
    }

    /// Where the key called `key` is.
    pub fn key(&self, key: &str) -> PathBuf {
        self.dir.join(key)
    }
}
