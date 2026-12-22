//! A connection's incoming lines, read on their own thread, so MCP's `notifications/cancelled` is heard while the call it names is still
//! running or waiting its turn (B160). Requests are still served one at a time, in order.
use crate::{error, MAX_MESSAGE};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, ErrorKind},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{sync_channel, Receiver, SyncSender},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};
use vixen_session::studio_display::cancel::{By, Token};

/// Lines read ahead of the one being served. A client that sends more has to wait, and so do its cancels.
const READ_AHEAD: usize = 256;

pub(crate) enum Message {
    /// `token` is None for a message that can't be cancelled: a notification, or `initialize`.
    Request { value: Value, token: Option<Arc<Token>> },
    /// Not a message; the error reply to send.
    Refused(Value),
}

pub(crate) struct Inbox {
    /// The requests read and not answered yet, by their JSON-RPC id.
    requests: Mutex<Vec<(Value, Arc<Token>)>>,
    unanswered: AtomicUsize,
    /// When the last bytes came in or the last message was done with.
    active: Mutex<Instant>,
}
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}
impl Inbox {
    /// Starts reading. The channel ends with the input, after an error that ended it. With `idle`, the input must time out its reads now
    /// and then; the connection ends once nothing came in for that long and nothing is being served.
    pub(crate) fn open(input: impl BufRead + Send + 'static, idle: Option<Duration>) -> io::Result<(Arc<Self>, Receiver<io::Result<Message>>)> {
        let inbox = Arc::new(Self { requests: Mutex::default(), unanswered: AtomicUsize::new(0), active: Mutex::new(Instant::now()) });
        let (send, messages) = sync_channel(READ_AHEAD);
        let reading = inbox.clone();
        thread::Builder::new().name("mcp-reader".into()).spawn(move || reading.read(input, idle, send))?;
        Ok((inbox, messages))
    }
    /// The message is done with, answered or not.
    pub(crate) fn done(&self, token: Option<&Arc<Token>>) {
        if let Some(token) = token {
            lock(&self.requests).retain(|(_, t)| !Arc::ptr_eq(t, token));
        }
        *lock(&self.active) = Instant::now();
        self.unanswered.fetch_sub(1, Ordering::AcqRel);
    }
    fn read(&self, mut input: impl BufRead, idle: Option<Duration>, send: SyncSender<io::Result<Message>>) {
        loop {
            let message = match self.line(&mut input, idle) {
                Ok(None) => return,
                Ok(Some(line)) => match self.message(line) {
                    Some(message) => Ok(message),
                    None => continue,
                },
                Err(e) => Err(e),
            };
            let ended = message.is_err();
            self.unanswered.fetch_add(1, Ordering::AcqRel);
            if send.send(message).is_err() || ended {
                return;
            }
        }
    }
    /// The next line, or Err(TooLong) in place of one over the limit, which is discarded without buffering it. None at the end.
    fn line(&self, input: &mut impl BufRead, idle: Option<Duration>) -> io::Result<Option<Result<Vec<u8>, TooLong>>> {
        let mut line = Vec::new();
        let mut too_long = false;
        loop {
            let buffer = match input.fill_buf() {
                Ok(buffer) => buffer,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => match idle {
                    Some(idle) if self.unanswered.load(Ordering::Acquire) > 0 || lock(&self.active).elapsed() < idle => continue,
                    _ => return Err(e),
                },
                Err(e) => return Err(e),
            };
            *lock(&self.active) = Instant::now();
            let end = buffer.iter().position(|&b| b == b'\n');
            let taken = end.map_or(buffer.len(), |end| end + 1);
            if taken > 0 && !too_long {
                too_long = line.len() + taken > MAX_MESSAGE;
                if too_long {
                    line = Vec::new();
                } else {
                    line.extend_from_slice(&buffer[..taken]);
                }
            }
            input.consume(taken);
            if end.is_some() || taken == 0 {
                return Ok(match too_long {
                    true => Some(Err(TooLong)),
                    false => (!line.is_empty()).then_some(Ok(line)),
                });
            }
        }
    }
    /// None for a cancel, which is carried out here.
    fn message(&self, line: Result<Vec<u8>, TooLong>) -> Option<Message> {
        let Ok(line) = line else {
            return Some(Message::Refused(error(Value::Null, -32600, "MCP message exceeds 1 MiB; split it, or pass a large batch as opsFile")));
        };
        let Ok(value) = serde_json::from_slice::<Value>(&line) else {
            return Some(Message::Refused(error(Value::Null, -32700, "Parse error")));
        };
        let method = value.get("method").and_then(Value::as_str);
        let Some(id) = value.get("id") else {
            if method == Some("notifications/cancelled") && value["jsonrpc"] == "2.0" {
                self.cancel(&value["params"]["requestId"]);
                return None;
            }
            return Some(Message::Request { value, token: None });
        };
        // MCP doesn't let a client cancel initialize.
        let token = ((id.is_string() || id.is_number()) && method != Some("initialize")).then(|| {
            let token = Arc::new(Token::default());
            lock(&self.requests).push((id.clone(), token.clone()));
            token
        });
        Some(Message::Request { value, token })
    }
    /// A request that isn't here has been answered already, or never came: MCP says to ignore that.
    fn cancel(&self, id: &Value) {
        for (_, token) in lock(&self.requests).iter().filter(|(known, _)| known == id) {
            token.cancel(By::Client);
        }
    }
}
struct TooLong;

/// Whether the client withdrew this request.
pub(crate) fn withdrawn(token: Option<&Arc<Token>>) -> bool {
    token.is_some_and(|t| t.cancelled_by() == Some(By::Client))
}
/// The reply to send: none for a call that stopped because the client withdrew it. One that finished all the same says so.
pub(crate) fn reply(response: Option<Value>, token: Option<&Arc<Token>>) -> Option<Value> {
    response.filter(|r| !(withdrawn(token) && r.pointer("/result/isError") == Some(&json!(true))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: Vec<u8>) -> (Arc<Inbox>, Vec<Message>) {
        let (inbox, messages) = Inbox::open(io::Cursor::new(text), None).unwrap();
        let messages = messages.iter().map(Result::unwrap).collect();
        (inbox, messages)
    }

    #[test]
    fn an_oversized_line_is_refused_and_the_next_one_read() {
        let mut text = vec![b'x'; MAX_MESSAGE];
        text.extend(b"\nnot json\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}");
        let (_, messages) = read(text);
        let codes: Vec<i64> = messages.iter().filter_map(|m| match m { Message::Refused(e) => e["error"]["code"].as_i64(), _ => None }).collect();
        assert_eq!(codes, [-32600, -32700]);
        // The last line counts without a newline too.
        assert!(matches!(&messages[2], Message::Request { value, token: Some(_) } if value["id"] == 1));
        assert_eq!(messages.len(), 3);
    }

    #[test]
    fn a_cancel_reaches_only_the_waiting_request_it_names() {
        let lines = [
            json!({"jsonrpc":"2.0","id":0,"method":"initialize"}),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call"}),
            json!({"jsonrpc":"2.0","id":"1","method":"tools/call"}),
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"1","reason":"Esc"}}),
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":0}}),
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":9}}),
            json!({"jsonrpc":"2.0","method":"notifications/cancelled"}),
        ];
        let (inbox, messages) = read(lines.iter().map(|l| format!("{l}\n")).collect::<String>().into_bytes());
        let tokens: Vec<_> = messages.iter().map(|m| match m { Message::Request { token, .. } => token.clone(), _ => None }).collect();
        assert_eq!(tokens.iter().map(|t| withdrawn(t.as_ref())).collect::<Vec<_>>(), [false, false, true], "cancels aren't messages to serve");
        assert!(tokens[0].is_none());
        inbox.done(tokens[1].as_ref());
        inbox.cancel(&json!(1));
        assert!(!withdrawn(tokens[1].as_ref()), "already answered");
        let failed = Some(json!({"id":"1","result":{"isError":true}}));
        assert!(reply(failed.clone(), tokens[2].as_ref()).is_none());
        assert!(reply(failed, tokens[1].as_ref()).is_some());
        assert!(reply(Some(json!({"id":"1","result":{"isError":false}})), tokens[2].as_ref()).is_some(), "it finished");
    }
}
