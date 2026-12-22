//! The accept loop. Ports `SocketControlServer+AcceptSource.swift` and `ControlConnection.swift`.

#![cfg(windows)]

use crate::handlers::{register_all, SharedApp};
use cmux_control_pipe::{JobTree, PipeListener, Variant};
use cmux_control_server::{Dispatcher, RateLimiter};
use std::io::{Read, Write};

use std::sync::Arc;

/// The largest single request line the server will buffer.
///
/// Matches `PreauthLimits::maximum_bytes`: a client that never sends a newline must not be able to
/// grow the server's buffer without bound.
const MAX_LINE_BYTES: usize = 64 * 1024;

/// A running control socket.
pub struct Server {
    listener: PipeListener,
    dispatcher: Arc<Dispatcher>,
    job: Arc<JobTree>,
}

impl Server {
    /// Bind `variant`'s pipe and install the handler families.
    ///
    /// The Job Object is created here and the current process assigned to it, which is what makes
    /// every later child a provable descendant — see
    /// [ADR 0005](../../../../cmux-port/DECISIONS/0005-control-socket-transport.md).
    pub fn bind(variant: &Variant, app: SharedApp) -> std::io::Result<Self> {
        let listener = PipeListener::bind(variant)?;
        let job = Arc::new(JobTree::create()?);
        let mut dispatcher = Dispatcher::new();
        register_all(&mut dispatcher, &app);
        Ok(Self {
            listener,
            dispatcher: Arc::new(dispatcher),
            job,
        })
    }

    /// Bind in a given access mode.
    pub fn bind_with_mode(
        variant: &Variant,
        app: SharedApp,
        mode: cmux_control_auth::AccessMode,
    ) -> std::io::Result<Self> {
        let listener = PipeListener::bind(variant)?;
        let job = Arc::new(JobTree::create()?);
        let mut dispatcher = Dispatcher::new().with_access_mode(mode);
        register_all(&mut dispatcher, &app);
        Ok(Self {
            listener,
            dispatcher: Arc::new(dispatcher),
            job,
        })
    }

    /// The bound pipe name.
    pub fn name(&self) -> &str {
        self.listener.name()
    }

    /// Accept one connection and serve it **on this thread**.
    ///
    /// Only for tests that drive a single client. A host must use [`Self::serve_forever`], which
    /// serves each connection on its own thread — see the warning there.
    pub fn serve_one(&mut self) -> std::io::Result<()> {
        let connection = self.listener.accept()?;
        Self::serve_connection(connection, self.dispatcher.clone(), self.job.clone())
    }

    /// Serve one accepted connection until the client hangs up.
    fn serve_connection(
        mut connection: cmux_control_pipe::Connection,
        dispatcher: Arc<Dispatcher>,
        job: Arc<JobTree>,
    ) -> std::io::Result<()> {
        let peer = *connection.peer();
        let mut limiter = RateLimiter::new(Default::default(), now_ns());

        // Buffer held across reads, not rebuilt per line. A `BufReader` constructed inside the loop
        // would read ahead, then be dropped with those bytes still in it — silently losing the
        // second and later requests of any pipelined client.
        let mut pending: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        'connection: loop {
            // Drain whole lines already buffered before reading more.
            while let Some(index) = pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = pending.drain(..=index).collect();
                let text = String::from_utf8_lossy(&line);
                let trimmed = text.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    continue;
                }
                let response = dispatcher.handle_line(
                    trimmed,
                    &peer,
                    &mut limiter,
                    now_ns(),
                    // Sprint 3 does not mint capability tokens yet, so descent is the live path.
                    |_| false,
                    |pid| job.contains(pid),
                );
                match response {
                    Some(response) => {
                        connection.write_all(response.as_bytes())?;
                        connection.write_all(b"\n")?;
                    }
                    // An unroutable line closes without a reply, by design.
                    None => break 'connection,
                }
            }
            let read = connection.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            pending.extend_from_slice(&chunk[..read]);
            if pending.len() > MAX_LINE_BYTES {
                // A client sending an unbounded line without a newline must not grow the server's
                // buffer forever. Matching the preauthorization byte cap.
                break;
            }
        }
        Ok(())
    }

    /// Serve connections until the process exits, **one thread per client**.
    ///
    /// ⚠️ Serving serially does not work, and the failure is not obvious. A client that holds its
    /// connection open — which every long-lived caller does, including `tests_v2`' own harness and
    /// the macOS `events.stream` subscriber — would occupy the single serving thread forever. Every
    /// shell hook would then connect successfully (a pending instance exists), write its line, and
    /// block in `read` waiting for a reply that cannot come until the long-lived client disconnects.
    ///
    /// Each connection also gets its **own rate limiter**, which is the contract:
    /// `ControlClientRateLimiter` is documented as per-connection so backpressure lands on the one
    /// hot client "while unrelated clients continue through the pool".
    pub fn serve_forever(mut self) -> std::io::Result<()> {
        loop {
            let connection = self.listener.accept()?;
            let dispatcher = self.dispatcher.clone();
            let job = self.job.clone();
            std::thread::Builder::new()
                .name("cmux-control-connection".to_owned())
                .spawn(move || {
                    // A failed connection is that client's problem, not the server's: log nothing and
                    // keep accepting. Propagating would take the whole socket down with one bad peer.
                    let _ = Self::serve_connection(connection, dispatcher, job);
                })?;
        }
    }
}

fn now_ns() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::App;
    use cmux_control_auth::AccessMode;
    use std::io::{BufRead, BufReader};
    use std::sync::Mutex;

    /// Drive a real pipe end to end: bind, connect, send, read.
    ///
    /// `slug` must be unique per test: cargo runs tests in parallel threads of one process, so a
    /// PID-derived name would have two tests contending for the same pipe and the loser would see
    /// `Access is denied` from `FILE_FLAG_FIRST_PIPE_INSTANCE`.
    fn round_trip(slug: &str, requests: &[&str]) -> Vec<String> {
        let variant = Variant::Dev(Some(format!("srv{}{slug}", std::process::id())));
        let app: SharedApp = Arc::new(Mutex::new(App::new()));
        let mut server = Server::bind_with_mode(&variant, app, AccessMode::AllowAll).expect("bind");
        let name = server.name().to_owned();

        let handle = std::thread::spawn(move || {
            server.serve_one().expect("serve");
        });

        let mut client = cmux_control_pipe::connect(&name, 5_000).expect("connect");
        let mut replies = Vec::new();
        for request in requests {
            client.write_all(request.as_bytes()).expect("write");
            client.write_all(b"\n").expect("newline");
            let mut line = String::new();
            BufReader::new(&mut client).read_line(&mut line).expect("read");
            replies.push(line.trim().to_owned());
        }
        drop(client);
        let _ = handle.join();
        replies
    }

    #[test]
    fn a_real_client_pings_over_a_real_pipe() {
        let replies = round_trip("ping", &[r#"{"method":"system.ping","id":"1"}"#]);
        let parsed: serde_json::Value = serde_json::from_str(&replies[0]).expect("json");
        assert_eq!(parsed["ok"], serde_json::json!(true));
        assert_eq!(parsed["id"], serde_json::json!("1"));
    }

    #[test]
    fn the_server_reports_its_own_topology_to_a_real_client() {
        let replies = round_trip("ident", &[r#"{"method":"system.identify","id":"1"}"#]);
        let parsed: serde_json::Value = serde_json::from_str(&replies[0]).expect("json");
        assert_eq!(parsed["result"]["window_ref"], serde_json::json!("window:1"));
    }
}
