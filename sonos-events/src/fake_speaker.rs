//! A scripted speaker on `127.0.0.1:1400` for tests that drive real GENA calls.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// How the fake speaker answers a RENEW (a SUBSCRIBE carrying a `SID`).
#[derive(Clone, Copy)]
pub(crate) enum RenewReply {
    /// `412 Precondition Failed`, as from a speaker that rebooted and forgot the SID.
    PreconditionFailed,
    /// `200 OK`, granting this many seconds.
    Grant(u32),
    /// `500 Internal Server Error`: a failure that does not mean the SID is gone.
    ServerError,
}

/// A scripted speaker on `127.0.0.1:1400`, answering one GENA request per connection.
///
/// A SUBSCRIBE without a `SID` header gets the next SID from `sids` (or, once they run out,
/// a `500` logged as `"SUBSCRIBE UNSCRIPTED"`); the first is granted
/// `first_grant` seconds and any later one 1800. A RENEW is answered per [`RenewReply`].
/// An UNSUBSCRIBE gets `200`. Each request is logged as `"METHOD sid"` with the time it
/// arrived.
pub(crate) struct FakeSpeaker {
    log: Arc<Mutex<Vec<(Instant, String)>>>,
    /// The `CALLBACK` URL of the latest SUBSCRIBE that carried one.
    callback: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeSpeaker {
    /// `None` when port 1400 is taken, in which case the caller skips. Callers hold
    /// `crate::SPEAKER_PORT_LOCK`.
    pub(crate) fn bind(sids: &[&str], first_grant: u32, renew: RenewReply) -> Option<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:1400").ok()?;
        let log = Arc::new(Mutex::new(Vec::new()));
        let callback = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let mut sids: VecDeque<String> = sids.iter().map(|s| s.to_string()).collect();
        let mut granted = first_grant;

        let thread = std::thread::spawn({
            let log = Arc::clone(&log);
            let callback = Arc::clone(&callback);
            let stop = Arc::clone(&stop);
            move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let Ok(mut stream) = stream else { continue };
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut method = String::new();
                    let mut sid = None;
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        let trimmed = line.trim_end();
                        if trimmed.is_empty() {
                            break;
                        }
                        if method.is_empty() {
                            method = trimmed.split(' ').next().unwrap_or("").to_string();
                        } else if let Some((name, value)) = trimmed.split_once(':') {
                            if name.eq_ignore_ascii_case("SID") {
                                sid = Some(value.trim().to_string());
                            } else if name.eq_ignore_ascii_case("CALLBACK") {
                                let url =
                                    value.trim().trim_start_matches('<').trim_end_matches('>');
                                *callback.lock().unwrap() = Some(url.to_string());
                            }
                        }
                        line.clear();
                    }

                    let response = match (method.as_str(), &sid, renew) {
                        ("SUBSCRIBE", None, _) if sids.is_empty() => {
                            // Answered and logged rather than panicking, so a test that
                            // counts requests sees an unexpected SUBSCRIBE instead of a
                            // silently dead speaker thread.
                            sid = Some("UNSCRIPTED".into());
                            "HTTP/1.1 500 Internal Server Error\r\n".into()
                        }
                        ("SUBSCRIBE", None, _) => {
                            let new_sid = sids.pop_front().expect("checked non-empty above");
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nSID: {new_sid}\r\n\
                                 TIMEOUT: Second-{granted}\r\n"
                            );
                            granted = 1800;
                            sid = Some(new_sid);
                            response
                        }
                        ("SUBSCRIBE", Some(_), RenewReply::PreconditionFailed) => {
                            "HTTP/1.1 412 Precondition Failed\r\n".into()
                        }
                        ("SUBSCRIBE", Some(_), RenewReply::ServerError) => {
                            "HTTP/1.1 500 Internal Server Error\r\n".into()
                        }
                        ("SUBSCRIBE", Some(sid), RenewReply::Grant(secs)) => {
                            format!("HTTP/1.1 200 OK\r\nSID: {sid}\r\nTIMEOUT: Second-{secs}\r\n")
                        }
                        _ => "HTTP/1.1 200 OK\r\n".into(),
                    };
                    log.lock().unwrap().push((
                        Instant::now(),
                        format!("{method} {}", sid.as_deref().unwrap_or("-")),
                    ));
                    let _ = stream.write_all(
                        format!("{response}Content-Length: 0\r\nConnection: close\r\n\r\n")
                            .as_bytes(),
                    );
                }
            }
        });

        Some(Self {
            log,
            callback,
            stop,
            thread: Some(thread),
        })
    }

    /// Every request so far, in arrival order.
    pub(crate) fn requests(&self) -> Vec<String> {
        self.timed_requests().into_iter().map(|(_, r)| r).collect()
    }

    /// The `CALLBACK` URL of the latest SUBSCRIBE that carried one: where the
    /// subscriber wants its NOTIFYs.
    pub(crate) fn callback_url(&self) -> Option<String> {
        self.callback.lock().unwrap().clone()
    }

    /// Every request so far, with the time it arrived.
    pub(crate) fn timed_requests(&self) -> Vec<(Instant, String)> {
        self.log.lock().unwrap().clone()
    }
}

impl Drop for FakeSpeaker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocked `accept` so the thread sees the flag.
        let _ = std::net::TcpStream::connect("127.0.0.1:1400");
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
