//! Agent Chat against the scripted agent (`studio-chat-fixture`): no account, no network.
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use studio_chat::chat::{Limits, Status};
use studio_chat::{Chat, Launch, Part, Session};

fn launch(args: &[&str]) -> Launch {
    Launch {
        id: "custom".into(),
        name: "Fixture".into(),
        program: PathBuf::from(env!("CARGO_BIN_EXE_studio-chat-fixture")),
        args: args.iter().map(|a| a.to_string()).collect(),
        path: "/usr/bin:/bin".into(),
        workspace: std::env::temp_dir(),
    }
}

fn session() -> Session {
    Session { helper: "/nowhere/vixen-studio-mcp".into(), profile: "/nowhere/show".into() }
}

fn limits() -> Limits {
    Limits { start: Duration::from_secs(20), stop: Duration::from_millis(700) }
}

fn started(args: &[&str]) -> Chat {
    let chat = Chat::new(limits(), |_| {});
    chat.start(launch(args), session());
    chat
}

fn wait(chat: &Chat, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let started = Instant::now();
    loop {
        let now = chat.snapshot(0, 0);
        if done(&now) {
            return now;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "never {what}: {now:#}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn status(chat: &Chat, status: &str) -> Value {
    wait(chat, status, |s| s["status"] == status)
}

fn of<'a>(snapshot: &'a Value, kind: &str) -> Vec<&'a Value> {
    snapshot["items"].as_array().unwrap().iter().filter(|i| i["kind"] == kind).collect()
}

#[test]
fn a_reply_streams_into_one_message() {
    let chat = Chat::new(limits(), |_| {});
    assert!(chat.send("hello").is_err(), "nothing runs until an agent is started");
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    chat.observe(Some(Box::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    })));
    chat.start(launch(&[]), session());
    // Sent before it's ready: it waits, and only one can.
    chat.send("  hello there you  ").unwrap();
    assert!(chat.send("again").is_err());
    let end = wait(&chat, "answered", |s| s["status"] == "ready" && !of(s, "agent").is_empty() && s["cost"] == "$0.02");
    assert_eq!(of(&end, "user")[0]["text"], "hello there you");
    assert_eq!(of(&end, "agent").iter().map(|i| i["text"].as_str().unwrap()).collect::<Vec<_>>(), ["hello there you"]);
    assert_eq!(of(&end, "thought").len(), 1);
    assert_eq!(of(&end, "plan").iter().map(|i| i["text"].as_str().unwrap()).collect::<Vec<_>>(), ["✓ Say it back"], "one plan, updated in place");
    assert!(calls.load(Ordering::SeqCst) > 0);
    // Only what changed comes after a revision, and everything again for another chat number.
    let (number, revision) = (end["chat"].as_u64().unwrap(), end["revision"].as_u64().unwrap());
    assert_eq!(chat.snapshot(number, revision)["items"], json!([]));
    assert_eq!(chat.snapshot(number - 1, revision)["items"], end["items"]);
    // New Chat clears it.
    chat.start(launch(&[]), session());
    let fresh = status(&chat, "ready");
    assert_eq!((fresh["items"].as_array().unwrap().len(), fresh["chat"].as_u64().unwrap()), (0, number + 1));
    chat.shutdown();
}

#[test]
fn permission_is_always_the_users_to_give() {
    let chat = started(&[]);
    status(&chat, "ready");
    chat.send("shell rm -rf everything").unwrap();
    let asked = wait(&chat, "asked", |s| s["permission"].is_object());
    let question = &asked["permission"];
    assert_eq!((&question["title"], &question["studio"]), (&json!("rm -rf everything"), &json!(false)));
    assert_eq!(question["options"][1], json!({"id": "allow", "name": "Allow Once", "kind": "allow_once"}));
    // It waits for as long as it takes, and takes only an answer that was offered.
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(chat.status(), Status::Working);
    let id = question["id"].as_u64().unwrap();
    assert!(chat.answer(id, "sudo").is_err());
    assert!(chat.answer(id + 100, "allow").is_err());
    chat.answer(id, "reject").unwrap();
    assert!(chat.answer(id, "allow").is_err(), "once");
    let end = status(&chat, "ready");
    assert_eq!(of(&end, "agent")[0]["text"], "You said no.");
    assert_eq!((&of(&end, "tool")[0]["status"], &of(&end, "tool")[0]["outcome"]), (&json!("stopped"), &json!("You didn’t allow this.")));

    // Stop answers an open question with "cancelled", never with a yes.
    chat.send("shell again").unwrap();
    wait(&chat, "asked again", |s| s["permission"].is_object());
    chat.stop();
    let end = status(&chat, "ready");
    assert!(end["permission"].is_null());
    assert_eq!(of(&end, "agent").last().unwrap()["text"], "You said no.");
    assert_eq!(of(&end, "note")[0]["text"], "Stopped.");
    chat.shutdown();
}

#[test]
fn stop_ends_the_turn_and_a_stuck_agent() {
    let chat = started(&[]);
    status(&chat, "ready");
    chat.send("slow").unwrap();
    wait(&chat, "talking", |s| !of(s, "agent").is_empty());
    assert!(chat.send("more").is_err());
    chat.stop();
    let end = status(&chat, "ready");
    assert_eq!((&of(&end, "tool")[0]["status"], &of(&end, "tool")[0]["title"]), (&json!("stopped"), &json!("Render sequence")));
    // The same chat goes on.
    chat.send("still here").unwrap();
    wait(&chat, "answered", |s| of(s, "agent").last().is_some_and(|i| i["text"] == "still here"));
    status(&chat, "ready");
    // One that ignores Stop is ended, by itself after the limit.
    chat.send("stuck").unwrap();
    wait(&chat, "stuck", |s| of(s, "agent").last().is_some_and(|i| i["text"] == "Not stopping."));
    chat.stop();
    let end = status(&chat, "failed");
    assert!(end["problem"]["title"].as_str().unwrap().contains("didn’t stop"));
    // Or at once with a second Stop.
    chat.start(launch(&[]), session());
    status(&chat, "ready");
    chat.send("stuck").unwrap();
    status(&chat, "working");
    chat.stop();
    chat.stop();
    assert_eq!(chat.status(), Status::Failed);
}

#[test]
fn trouble_says_what_happened() {
    for (args, title, detail) in [
        (&["--fail"][..], "The agent stopped unexpectedly", "no batteries"),
        (&["--version-2"], "This agent speaks a different version of ACP", "version 1"),
    ] {
        let end = status(&started(args), "failed");
        assert_eq!(end["problem"]["title"], title);
        assert!(end["problem"]["detail"].as_str().unwrap().contains(detail), "{end}");
    }
    let quiet = Chat::new(Limits { start: Duration::from_millis(500), ..limits() }, |_| {});
    quiet.start(launch(&["--silent"]), session());
    assert_eq!(status(&quiet, "failed")["problem"]["title"], "The agent didn’t answer");
    quiet.start(Launch { program: "/nowhere/agent".into(), ..launch(&[]) }, session());
    assert_eq!(status(&quiet, "failed")["problem"]["title"], "The agent could not start");

    let log = Arc::new(Mutex::new(Vec::new()));
    let lines = log.clone();
    let chat = Chat::new(limits(), move |line| lines.lock().unwrap().push(line.to_string()));
    chat.start(launch(&[]), session());
    status(&chat, "ready");
    chat.send("crash").unwrap();
    let end = status(&chat, "failed");
    assert!(end["problem"]["detail"].as_str().unwrap().contains("status 3"));
    assert!(end["problem"]["detail"].as_str().unwrap().contains("out of glitter"), "the agent's own words are shown");
    let log = log.lock().unwrap().join("\n");
    assert!(log.contains("stopped unexpectedly") && !log.contains("glitter") && !log.contains("crash"), "but never logged: {log}");
    // Try Again keeps the messages, and says the new agent hasn't seen them.
    chat.retry(launch(&[]), session());
    let end = status(&chat, "ready");
    assert_eq!(of(&end, "agent")[0]["text"], "Oh no");
    assert!(of(&end, "note").last().unwrap()["text"].as_str().unwrap().contains("doesn’t remember"));
    for (say, note) in [("limit", "length limit"), ("refuse", "declined")] {
        chat.send(say).unwrap();
        let end = wait(&chat, say, |s| s["status"] == "ready" && of(s, "note").last().is_some_and(|n| n["text"].as_str().unwrap().contains(note)));
        assert!(end["problem"].is_null());
    }
    // The agent gets no file access through Studio.
    chat.send("client-file").unwrap();
    wait(&chat, "refused", |s| of(s, "agent").last().is_some_and(|i| i["text"] == "error -32601"));
    chat.shutdown();
}

#[test]
fn signing_in_is_the_agents_business() {
    let chat = started(&["--sign-in"]);
    chat.send("hello").unwrap();
    let wants = status(&chat, "signIn");
    // The method that would have Studio handle a key isn't offered.
    assert_eq!(wants["auth"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect::<Vec<_>>(), ["web", "bad"]);
    assert!(chat.sign_in("key").is_err());
    chat.sign_in("bad").unwrap();
    let failed = wait(&chat, "refused", |s| s["status"] == "signIn" && s["problem"].is_object());
    assert_eq!(failed["problem"]["detail"], "No such account");
    assert_eq!(chat.sign_in("web").unwrap(), None);
    // The waiting message goes by itself, once.
    let end = wait(&chat, "answered", |s| s["status"] == "ready" && !of(s, "agent").is_empty());
    assert_eq!((of(&end, "user").len(), &of(&end, "agent")[0]["text"], &end["problem"]), (1, &json!("hello"), &Value::Null));
    // Signed out in the middle: back to signing in.
    chat.send("signout").unwrap();
    status(&chat, "signIn");
    chat.shutdown();

    let chat = started(&["--sign-in-terminal"]);
    status(&chat, "signIn");
    let command = chat.sign_in("term").unwrap().unwrap();
    assert!(command.contains("'GLITTER=1'") && command.ends_with("'--sign-in-terminal' '--login' 'it'\\''s me'"), "{command}");
    // It is a command a shell runs as written: the fixture starts, finds no input and exits.
    let ran = std::process::Command::new("/bin/sh").args(["-c", &command]).stdin(std::process::Stdio::null()).output().unwrap();
    assert!(ran.status.success() && String::from_utf8_lossy(&ran.stdout).contains("Welcome"), "{ran:?}");
    chat.shutdown();
}

#[test]
fn signing_in_again_goes_on_with_the_same_chat() {
    let kinds = |s: &Value| s["items"].as_array().unwrap().iter().map(|i| i["kind"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let signed_out = |args: &[&str]| {
        let chat = started(args);
        chat.send("recall").unwrap();
        let first = wait(&chat, "answered", |s| s["status"] == "ready" && !of(s, "agent").is_empty());
        assert_eq!(of(&first, "agent")[0]["text"], "s1 new");
        chat.send("signout\nrecall").unwrap();
        status(&chat, "signIn");
        chat
    };
    let answered = |chat: &Chat| wait(chat, "answered again", |s| s["status"] == "ready" && of(s, "agent").len() == 2);

    // The agent loads its session, in the same process or, after signing in elsewhere, in a new one. What it tells again isn't
    // shown twice, and the messages keep their reply numbers.
    for elsewhere in [false, true] {
        let chat = signed_out(&["--past"]);
        if elsewhere {
            chat.retry(launch(&["--past"]), session());
        } else {
            chat.sign_in("web").unwrap();
        }
        let end = answered(&chat);
        assert_eq!(kinds(&end), ["user", "agent", "user", "agent"], "{end:#}");
        assert!(of(&end, "agent")[1]["text"].as_str().unwrap().ends_with("s1 loaded"), "{end:#}");
        assert_eq!(of(&end, "user").iter().map(|i| i["reply"].as_u64().unwrap()).collect::<Vec<_>>(), [1, 2]);
        chat.shutdown();
    }
    // One that can't, or whose session won't load, starts another and says so.
    for args in [&[][..], &["--past-broken"]] {
        let chat = signed_out(args);
        chat.sign_in("web").unwrap();
        let end = answered(&chat);
        assert_eq!(kinds(&end), ["user", "agent", "user", "note", "agent"], "{end:#}");
        assert_eq!(of(&end, "note")[0]["text"], "The agent started again. It doesn’t remember the messages before your last one.");
        assert!(of(&end, "agent")[1]["text"].as_str().unwrap().ends_with("s2 new"), "{end:#}");
        chat.shutdown();
    }
    // Another agent never gets this one's session.
    let chat = signed_out(&["--past"]);
    chat.retry(Launch { id: "other".into(), ..launch(&["--past"]) }, session());
    wait(&chat, "told", |s| of(s, "note").len() == 1);
    chat.shutdown();
}

#[test]
fn nothing_is_left_running() {
    let log = Arc::new(Mutex::new(String::new()));
    let line = log.clone();
    let chat = Chat::new(limits(), move |text| *line.lock().unwrap() = text.to_string());
    chat.start(launch(&[]), session());
    status(&chat, "ready");
    chat.send("stuck").unwrap();
    status(&chat, "working");
    let pid: i32 = log.lock().unwrap().split("process ").nth(1).unwrap().trim_end_matches(')').parse().unwrap();
    let alive = || std::process::Command::new("/bin/kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().unwrap().success();
    assert!(alive());
    let began = Instant::now();
    chat.shutdown();
    assert!(!alive() && began.elapsed() < Duration::from_secs(3), "quitting is quick and leaves no process");
    assert_eq!(chat.status(), Status::Idle);
}

#[test]
fn what_is_open_goes_along_and_stays_out_of_the_message() {
    let replies = Arc::new(Mutex::new(Vec::new()));
    let begun = replies.clone();
    let chat = Chat::new(limits(), |_| {}).on_reply(move |reply| begun.lock().unwrap().push(reply));
    chat.start(launch(&[]), session());
    let part = Part { label: "Carol".into(), text: "Sequence “Carol” (sequenceId 1)".into() };
    chat.send_with("context", vec![part]).unwrap();
    let end = wait(&chat, "answered", |s| s["status"] == "ready" && !of(s, "agent").is_empty());
    let said = of(&end, "agent")[0]["text"].as_str().unwrap().to_string();
    assert!(said.contains("Sequence “Carol” (sequenceId 1)") && said.contains("not a request"), "{said}");
    assert_eq!((&of(&end, "user")[0]["text"], &of(&end, "user")[0]["context"], &of(&end, "user")[0]["reply"]), (&json!("context"), &json!(["Carol"]), &json!(1)));
    // Nothing open, nothing sent.
    chat.send("context").unwrap();
    let end = wait(&chat, "answered again", |s| s["status"] == "ready" && of(s, "agent").len() == 2);
    assert_eq!(of(&end, "agent")[1]["text"], "nothing");
    // Replies are counted over every chat, so an earlier chat's changes are never taken for this one's.
    chat.start(launch(&[]), session());
    chat.send("hi").unwrap();
    wait(&chat, "answered", |s| s["status"] == "ready" && !of(s, "agent").is_empty());
    assert_eq!(*replies.lock().unwrap(), [1, 2, 3]);
    // Signing in halfway sends the same message, with what came along.
    chat.send_with("signout\ncontext", vec![Part { label: "Garden".into(), text: "3D scene “Garden”".into() }]).unwrap();
    status(&chat, "signIn");
    chat.sign_in("web").unwrap();
    wait(&chat, "sent again", |s| s["status"] == "ready" && of(s, "agent").iter().any(|i| i["text"].as_str().unwrap().contains("Garden")));
    chat.shutdown();
}

#[test]
fn pictures_are_kept_as_they_came() {
    let chat = started(&[]);
    status(&chat, "ready");
    chat.send("picture").unwrap();
    let end = wait(&chat, "shown", |s| s["status"] == "ready" && !of(s, "picture").is_empty());
    let (call, alone) = (of(&end, "tool")[0], of(&end, "picture")[0]);
    assert_eq!(call["output"], "Here", "the picture isn't in the details as text");
    for item in [call, alone] {
        let id = item["pictures"][0]["id"].as_u64().unwrap();
        assert!(chat.picture(id).unwrap().starts_with(b"\x89PNG"));
    }
    let id = alone["pictures"][0]["id"].as_u64().unwrap();
    chat.start(launch(&[]), session());
    assert!(chat.picture(id).is_none(), "New Chat lets them go");
    chat.shutdown();
}

#[test]
fn past_chats_come_from_the_agent_and_open_with_their_messages() {
    let chat = Chat::new(limits(), |_| {});
    assert!(chat.list_past().is_err());
    chat.start(launch(&[]), session());
    assert!(status(&chat, "ready")["past"]["supported"] == false);
    chat.start(launch(&["--past"]), session());
    chat.list_past().unwrap(); // Before it's ready: asked as soon as it is.
    let listed = wait(&chat, "listed", |s| s["past"]["chats"].as_array().unwrap().len() == 2 && s["past"]["loading"] == false);
    // Newest first, over both pages; not the open chat, nor another folder's; no context in a title.
    assert_eq!(listed["past"]["chats"], json!([
        {"id": "past-2", "title": "Blue roof", "updated": "2026-12-20T10:00:00Z"},
        {"id": "past-1", "title": "Older chat", "updated": "2026-12-01T10:00:00Z"},
    ]));
    chat.send("hello").unwrap();
    wait(&chat, "answered", |s| s["status"] == "ready" && !of(s, "agent").is_empty());
    let number = chat.snapshot(0, 0)["chat"].as_u64().unwrap();
    chat.reopen(launch(&["--past"]), session(), "past-2");
    assert!(chat.send("too soon").unwrap_err().contains("opened"));
    let open = status(&chat, "ready");
    assert!(open["chat"].as_u64().unwrap() > number && open["opening"] == false);
    let kinds: Vec<&str> = open["items"].as_array().unwrap().iter().map(|i| i["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["user", "tool", "agent", "user", "agent"]);
    assert_eq!((&of(&open, "user")[0]["text"], &of(&open, "user")[0]["reply"]), (&json!("Make the roof blue"), &json!(0)));
    // It goes on from there.
    chat.send("more please").unwrap();
    wait(&chat, "answered", |s| s["status"] == "ready" && of(s, "agent").last().is_some_and(|i| i["text"] == "more please"));

    // One that can't be opened says so; Try Again tries the same chat.
    chat.reopen(launch(&["--past-broken"]), session(), "past-1");
    assert_eq!(status(&chat, "failed")["problem"]["title"], "The agent couldn’t open this chat");
    chat.retry(launch(&["--past"]), session());
    assert_eq!(of(&status(&chat, "ready"), "user").len(), 2);
    chat.reopen(launch(&[]), session(), "past-1");
    assert_eq!(status(&chat, "failed")["problem"]["title"], "This agent can’t reopen chats");
    // Signing in first is no way around it.
    chat.reopen(launch(&["--past", "--sign-in"]), session(), "past-1");
    status(&chat, "signIn");
    chat.sign_in("web").unwrap();
    assert_eq!(of(&status(&chat, "ready"), "agent").len(), 2);
    chat.shutdown();
}
