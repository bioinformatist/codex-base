use crate::{Result, contracts::*, ensure};
use nix::{
    errno::Errno,
    fcntl::{FcntlArg, OFlag, fcntl},
    poll::{PollFd, PollFlags, PollTimeout, poll},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::{self, BufRead, BufReader, Write},
    os::fd::AsFd,
    path::Path,
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

pub enum Input {
    Command(Value),
    Native(Value),
    Lost(String),
}
pub fn emit(value: &Value) -> Result<()> {
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, value)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}
fn lines(
    reader: impl std::io::Read + Send + 'static,
    tx: Sender<Input>,
    controller: bool,
) -> thread::JoinHandle<bool> {
    thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            let input = match line {
                Ok(line) => match strict_json(line.as_bytes()) {
                    Ok(v) => {
                        if controller {
                            Input::Command(v)
                        } else {
                            Input::Native(v)
                        }
                    }
                    Err(_) => Input::Lost(format!(
                        "invalid {} JSON",
                        if controller { "controller" } else { "native" }
                    )),
                },
                Err(_) => Input::Lost("native or controller stream read failed".into()),
            };
            if tx.send(input).is_err() {
                return false;
            }
        }
        let _ = tx.send(Input::Lost(
            if controller {
                "controller disconnected"
            } else {
                "App Server connection lost"
            }
            .into(),
        ));
        true
    })
}

#[derive(Default)]
pub struct TurnResult {
    pub status: String,
    completed_at: Option<u64>,
    report_id: Option<String>,
    pub text: String,
    pub text_error: Option<String>,
    pub error: Value,
    pub usage: Value,
}

#[derive(Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenThread {
    root: String,
    parent_thread_id: Option<String>,
    session_id: String,
    cwd: String,
    #[serde(skip)]
    latest_turn_id: Option<String>,
    pub turns: BTreeMap<String, String>,
    loaded: bool,
}

pub struct ControllerCommand {
    pub value: Value,
    pub cancel: Option<Cancel>,
}

pub struct Cancel {
    pub root: String,
    pub request: u64,
    pub settled: bool,
    pub seen_stops: u64,
    pub stopped: bool,
}

struct Submission {
    request: u64,
    turn: Option<String>,
    settled: bool,
}

#[derive(PartialEq)]
enum WriteState {
    Uncertain,
    Started,
    Collab(String),
    Mcp {
        server: String,
        tool: String,
        environment: Option<String>,
    },
    McpFinished,
}

type FamilyListing = BTreeMap<String, (Value, bool)>;
type ThreadRead = (Value, u64);
type TurnHistory = (Vec<(String, String)>, u64);

/// A connected official App Server, with only the native facts needed for acceptance.
pub struct Native {
    child: Child,
    stdout_reader: thread::JoinHandle<bool>,
    stdin: Option<ChildStdin>,
    rx: Receiver<Input>,
    commands: VecDeque<ControllerCommand>,
    next_id: u64,
    pub pending_turn: Option<(String, String)>,
    submissions: BTreeMap<String, Submission>,
    pub targets: [Option<String>; 2],
    pub turns: BTreeMap<(String, String), TurnResult>,
    pub usage: BTreeMap<String, Value>,
    unloaded: BTreeSet<String>,
    requests: BTreeMap<(Option<String>, String), bool>,
    writes: BTreeMap<(String, Option<String>, String, String), WriteState>,
    receivers: BTreeSet<(String, String)>,
    announced: BTreeMap<String, (Option<String>, String)>,
    activity: BTreeMap<String, u64>,
    // Thread status has no turn ID. Keep its boundary separate from named turns.
    pending_active: BTreeMap<String, BTreeMap<Option<String>, u64>>,
    stop_count: u64,
    last_stop: BTreeMap<String, u64>,
    system_errors: BTreeSet<String>,
    known_threads: BTreeSet<String>,
    pub roots: BTreeMap<String, Value>,
    frozen_members: BTreeMap<String, FrozenThread>,
    archive_deadline: Option<Instant>,
    archive_unloads: BTreeSet<String>,
}
impl Native {
    pub fn start(
        argv: &[String],
        cwd: &Path,
        vars: &BTreeMap<String, String>,
        controller: bool,
    ) -> Result<Self> {
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(cwd)
            .envs(vars)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("cannot start selected App Server: {e}"))?;
        let stdin = child.stdin.take();
        let (tx, rx) = mpsc::channel();
        let stdout_reader = lines(
            child.stdout.take().ok_or("missing native stdout")?,
            tx.clone(),
            false,
        );
        if controller {
            let _ = lines(std::io::stdin(), tx, true);
        }
        let mut client = Self {
            child,
            stdout_reader,
            stdin,
            rx,
            commands: VecDeque::new(),
            next_id: 0,
            pending_turn: None,
            submissions: BTreeMap::new(),
            targets: [None, None],
            turns: BTreeMap::new(),
            usage: BTreeMap::new(),
            unloaded: BTreeSet::new(),
            requests: BTreeMap::new(),
            writes: BTreeMap::new(),
            receivers: BTreeSet::new(),
            announced: BTreeMap::new(),
            activity: BTreeMap::new(),
            pending_active: BTreeMap::new(),
            stop_count: 0,
            last_stop: BTreeMap::new(),
            system_errors: BTreeSet::new(),
            known_threads: BTreeSet::new(),
            roots: BTreeMap::new(),
            frozen_members: BTreeMap::new(),
            archive_deadline: None,
            archive_unloads: BTreeSet::new(),
        };
        client.rpc("initialize",json!({"clientInfo":{"name":"codex_improve","version":"0.20.0"},"capabilities":{"experimentalApi":true}}))?;
        client.send(&json!({"method":"initialized"}))?;
        Ok(client)
    }
    fn send(&mut self, v: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().ok_or("native connection is closed")?;
        if let Some(deadline) = self.archive_deadline {
            let mut line = serde_json::to_vec(v)?;
            line.push(b'\n');
            let mut bytes = line.as_slice();
            while !bytes.is_empty() {
                remaining(deadline)?;
                match stdin.write(bytes) {
                    Ok(0) => return Err("native pipe stopped accepting data".into()),
                    Ok(n) => bytes = &bytes[n..],
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        let mut fd = [PollFd::new(stdin.as_fd(), PollFlags::POLLOUT)];
                        match poll(&mut fd, PollTimeout::try_from(remaining(deadline)?)?) {
                            Ok(_) | Err(Errno::EINTR) => {}
                            Err(e) => return Err(e.into()),
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e.into()),
                }
            }
            return Ok(());
        }
        serde_json::to_writer(&mut *stdin, v)?;
        writeln!(stdin)?;
        stdin.flush()?;
        Ok(())
    }
    pub fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        rpc_result(method, self.rpc_reply(method, params)?.0)
    }
    fn rpc_reply(&mut self, method: &str, params: Value) -> Result<(Value, u64)> {
        if !matches!(
            method,
            "thread/archive"
                | "turn/interrupt"
                | "turn/start"
                | "thread/backgroundTerminals/terminate"
        ) {
            self.drain()?;
        }
        self.next_id += 1;
        let id = self.next_id;
        if method == "turn/start" {
            let root = string(&params["threadId"])?;
            ensure(
                self.roots.contains_key(root),
                "unregistered native turn root",
            )?;
            self.pending_turn = None;
            self.system_errors.remove(root);
            self.frozen_members.remove(root);
            self.submissions.insert(
                root.into(),
                Submission {
                    request: id,
                    turn: None,
                    settled: false,
                },
            );
        }
        let sent_at = self.stop_count;
        self.send(&json!({"id":id,"method":method,"params":params}))
            .map_err(|_| format!("native {method} request delivery unknown"))?;
        loop {
            let input = if let Some(deadline) = self.archive_deadline {
                let received = self.rx.recv_timeout(remaining(deadline)?);
                remaining(deadline)?;
                received?
            } else {
                self.rx.recv()?
            };
            match input {
                Input::Lost(reason) => return Err(reason.into()),
                Input::Command(v) => self.queue(v),
                Input::Native(v) => {
                    if v.get("method").is_none() && v["id"] == id {
                        if method == "turn/start" && rpc_success(&v) {
                            let root = string(&params["threadId"])?;
                            let turn = native_id(&v["result"]["turn"]["id"])?;
                            ensure(
                                self.pending_turn
                                    .as_ref()
                                    .is_none_or(|(_, observed)| observed == turn),
                                "turn/start reply conflicts with turn/started",
                            )?;
                            self.submissions.get_mut(root).unwrap().turn = Some(turn.into());
                            self.pending_turn = None;
                        }
                        return Ok((v, sent_at));
                    }
                    if method == "turn/start"
                        && v["method"] == "turn/started"
                        && v["params"]["threadId"] == params["threadId"]
                    {
                        self.pending_turn = Some((
                            string(&params["threadId"])?.into(),
                            native_id(&v["params"]["turn"]["id"])?.into(),
                        ));
                    }
                    self.observe(v)?;
                }
            }
        }
    }
    pub fn next(&mut self) -> Result<Option<ControllerCommand>> {
        if let Some(v) = self.commands.pop_front() {
            return Ok(Some(v));
        }
        let input = self.rx.recv()?;
        self.receive(input)?;
        Ok(self.commands.pop_front())
    }
    fn receive(&mut self, input: Input) -> Result<()> {
        match input {
            Input::Command(v) => self.queue(v),
            Input::Native(v) => self.observe(v)?,
            Input::Lost(reason) => return Err(reason.into()),
        }
        Ok(())
    }
    pub fn drain(&mut self) -> Result<()> {
        while let Ok(input) = self.rx.try_recv() {
            if let Some(deadline) = self.archive_deadline {
                remaining(deadline)?;
            }
            self.receive(input)?;
        }
        Ok(())
    }
    fn queue(&mut self, value: Value) {
        let cancel = if value["op"] == "cancel" && keys(&value, &["op", "target"], &[]) {
            let target = match value["target"].as_str() {
                Some("implementation") => self.targets[0].as_ref(),
                Some("review") => self.targets[1].as_ref(),
                _ => None,
            };
            target.map(|root| {
                let submission = self.submissions.get(root);
                Cancel {
                    root: root.clone(),
                    request: submission.map_or(0, |s| s.request),
                    settled: submission.is_some_and(|s| s.settled),
                    seen_stops: self.stop_count,
                    stopped: false,
                }
            })
        } else {
            None
        };
        self.commands.push_back(ControllerCommand { value, cancel });
    }
    pub fn cancel_is_current(&self, cancel: &Cancel) -> bool {
        cancel.request == self.submissions.get(&cancel.root).map_or(0, |s| s.request)
    }
    // Order first turn completions and confirmed background terminal stops against cancels.
    fn note_stop(&mut self) -> u64 {
        self.stop_count += 1;
        self.stop_count
    }
    fn credit_pending_cancels(&mut self, root: &str, last_stop: u64) {
        let request = self.submissions.get(root).map_or(0, |s| s.request);
        for cancel in self
            .commands
            .iter_mut()
            .filter_map(|command| command.cancel.as_mut())
        {
            if cancel.root == root && cancel.request == request && cancel.seen_stops < last_stop {
                cancel.stopped = true;
            }
        }
    }
    pub fn blocks_finish(&mut self, root: &str) -> Result<bool> {
        self.drain()?;
        Ok(self.commands.iter().any(|command| {
            command.value["op"] == "close" && keys(&command.value, &["op"], &[])
                || command.cancel.as_ref().is_some_and(|cancel| {
                    cancel.root == root && !cancel.settled && self.cancel_is_current(cancel)
                })
        }))
    }
    pub fn settle(&mut self, root: &str) {
        self.submissions
            .entry(root.into())
            .or_insert(Submission {
                request: 0,
                turn: None,
                settled: false,
            })
            .settled = true;
    }
    fn observe(&mut self, v: Value) -> Result<()> {
        let method = string(&v["method"])?;
        let p = &v["params"];
        if v.get("id").is_some() {
            ensure(
                self.archive_deadline.is_none(),
                "pending native request during archive",
            )?;
            ensure(
                v["id"].is_string() || v["id"].is_i64(),
                "invalid native request ID",
            )?;
            let thread = p["threadId"].as_str().map(str::to_owned);
            if let Some(id) = &thread {
                native_id(&p["threadId"])?;
                self.mark_activity(id)?;
            }
            let question = method == "item/tool/requestUserInput";
            ensure(
                self.requests
                    .insert((thread, v["id"].to_string()), question)
                    .is_none(),
                "duplicate pending native request",
            )?;
            if question {
                emit(&json!({"question":v}))?;
            } else {
                // Denial does not prove that the server cleared the pending request.
                self.send(&json!({"id":v["id"],"error":{"code":-32601,"message":"Improve does not authorize this server request"}}))
                    .map_err(|_| "native request denial delivery unknown")?;
            }
            return Ok(());
        }
        match method {
            "model/rerouted" => {
                return Err("native model changed; no fallback is authorized".into());
            }
            "thread/started" => {
                let thread = &p["thread"];
                let id = native_id(&thread["id"])?;
                let parent = parent_id(thread)?;
                let session = native_id(&thread["sessionId"])?;
                self.check_frozen_membership(id, parent, session, true)?;
                ensure(
                    self.archive_deadline.is_none(),
                    "new native thread during archive",
                )?;
                self.observe_family_status(id, &thread["status"]["type"], self.stop_count)?;
                let identity = (parent.map(str::to_owned), session.into());
                ensure(
                    self.announced
                        .entry(id.into())
                        .or_insert_with(|| identity.clone())
                        == &identity,
                    format!("conflicting native thread announcements for {id}"),
                )?;
            }
            "serverRequest/resolved" => {
                let id = native_id(&p["threadId"])?;
                ensure(
                    p["requestId"].is_string() || p["requestId"].is_i64(),
                    "invalid resolved native request ID",
                )?;
                self.requests
                    .remove(&(Some(id.into()), p["requestId"].to_string()));
            }
            "thread/closed" | "thread/status/changed"
                if method == "thread/closed" || p["status"]["type"] == "notLoaded" =>
            {
                let id = native_id(&p["threadId"])?;
                if self.archive_deadline.is_some() {
                    return self.observe_family_status(id, &json!("notLoaded"), self.stop_count);
                }
                ensure(
                    !self.roots.contains_key(id),
                    "loaded task root lost; a new budget root requires authorization",
                )?;
                ensure(
                    self.frozen_members.contains_key(id) && !self.activity.contains_key(id)
                        || !self.observed_threads().any(|thread| thread == id),
                    format!("native descendant {id} unloaded before its freeze was confirmed"),
                )?;
                self.unloaded.insert(id.into());
            }
            "thread/status/changed" => {
                let id = native_id(&p["threadId"])?;
                self.observe_family_status(id, &p["status"]["type"], self.stop_count)?;
            }
            "thread/tokenUsage/updated" => {
                self.usage
                    .insert(string(&p["threadId"])?.into(), p["tokenUsage"].clone());
                let key = (string(&p["threadId"])?.into(), string(&p["turnId"])?.into());
                self.turns.entry(key).or_default().usage = p["tokenUsage"].clone();
            }
            "turn/started" | "turn/completed" => {
                let turn_id = native_id(&p["turn"]["id"])?;
                let key = (native_id(&p["threadId"])?.to_owned(), turn_id.to_owned());
                let status = string(&p["turn"]["status"])?;
                let completed = method == "turn/completed";
                ensure(
                    if completed {
                        terminal(status)
                    } else {
                        status == "inProgress"
                    },
                    "unexpected native turn status",
                )?;
                let error = native_error(&p["turn"]["error"]);
                let first_stop = self.turns.get(&key).and_then(|turn| turn.completed_at);
                let completed_at = if let Some(at) = first_stop {
                    let turn = &self.turns[&key];
                    ensure(
                        completed && turn.status == status && turn.error == error,
                        "conflicting native turn notifications",
                    )?;
                    Some(at)
                } else if completed {
                    if let Some(facts) = self.frozen_members.get(&key.0) {
                        ensure(
                            facts.turns.get(&key.1).is_some_and(|known| known == status),
                            format!("notification conflicts with terminal history for {}", key.0),
                        )?;
                    } else {
                        ensure(
                            !self.unloaded.contains(&key.0) && self.archive_deadline.is_none(),
                            format!(
                                "native completion without verified terminal history for {}",
                                key.0
                            ),
                        )?;
                    }
                    Some(self.note_stop())
                } else {
                    self.mark_active(&key.0, Some(&key.1), self.stop_count)?;
                    None
                };
                let root_report = completed && self.roots.contains_key(&key.0);
                let frozen = root_report && self.frozen_members.contains_key(&key.0);
                let turn = self.turns.entry(key).or_default();
                let fixed = frozen || first_stop.is_some() || turn.report_id.is_some();
                turn.status = status.into();
                turn.completed_at = completed_at;
                turn.error = error;
                if root_report && let Some(items) = p["turn"]["items"].as_array() {
                    for item in items {
                        final_text(turn, item, fixed)?;
                    }
                }
            }
            "item/completed" if p["item"]["type"] == "agentMessage" => {
                if let Some(id) = p["threadId"]
                    .as_str()
                    .filter(|id| self.roots.contains_key(*id))
                {
                    let turn_id = native_id(&p["turnId"])?;
                    let turn = self.turns.entry((id.into(), turn_id.into())).or_default();
                    let fixed = turn.completed_at.is_some() || self.frozen_members.contains_key(id);
                    final_text(turn, &p["item"], fixed)?;
                }
            }
            "item/started" | "item/completed" | "hook/started" | "hook/completed" => {
                self.observe_write(method, p)?;
            }
            _ => {}
        }
        if self.archive_deadline.is_none()
            && [
                "turn/started",
                "turn/completed",
                "thread/tokenUsage/updated",
                "thread/status/changed",
            ]
            .contains(&method)
        {
            emit(
                &json!({"event":method,"threadId":p["threadId"],"turnId":p.get("turnId").unwrap_or(&p["turn"]["id"]),"status":p["turn"]["status"],"usage":p["tokenUsage"]}),
            )?;
        }
        Ok(())
    }
    fn mark_activity(&mut self, id: &str) -> Result<()> {
        if let Some(facts) = self.frozen_members.get(id) {
            ensure(
                !self.frozen_members.contains_key(&facts.root),
                format!("native activity invalidated freeze for {id}"),
            )?;
        }
        ensure(
            !self.unloaded.contains(id),
            format!("native descendant {id} unloaded before its freeze was confirmed"),
        )?;
        ensure(
            self.archive_deadline.is_none(),
            "unexpected native activity during archive",
        )?;
        *self.activity.entry(id.into()).or_default() += 1;
        Ok(())
    }
    fn observed_threads(&self) -> impl Iterator<Item = &String> {
        self.activity.keys().chain(
            self.turns
                .iter()
                .filter_map(|((id, _), turn)| turn.completed_at.map(|_| id)),
        )
    }
    fn mark_active(&mut self, id: &str, turn: Option<&str>, seen_stops: u64) -> Result<()> {
        self.mark_activity(id)?;
        let boundary = self
            .pending_active
            .entry(id.into())
            .or_default()
            .entry(turn.map(str::to_owned))
            .or_default();
        *boundary = (*boundary).max(seen_stops);
        Ok(())
    }
    fn mark_system_error(&mut self, id: &str) -> Result<()> {
        ensure(
            self.roots.contains_key(id),
            format!("systemError on an unregistered native thread {id}"),
        )?;
        self.system_errors.insert(id.into());
        ensure(
            !self.frozen_members.contains_key(id) || self.failed_submission(id),
            format!("native thread {id} changed to systemError after freeze"),
        )
    }
    fn observe_receiver(&mut self, sender: &str, receiver: &str) -> Result<()> {
        if let Some(from) = self.frozen_members.get(sender)
            && self.frozen_members.contains_key(&from.root)
        {
            ensure(
                self.frozen_members
                    .get(receiver)
                    .is_some_and(|to| to.root == from.root),
                "unverified native agent tool receiver after freeze",
            )?;
        }
        self.receivers.insert((sender.into(), receiver.into()));
        Ok(())
    }
    fn observe_write(&mut self, method: &str, p: &Value) -> Result<()> {
        const AGENT_INTERACTION: &str =
            "native agent messaging or wake is prohibited: no consumption receipt";
        let hook = method.starts_with("hook/");
        let item = &p[if hook { "run" } else { "item" }];
        let kind = if hook { "hook" } else { string(&item["type"])? };
        if kind == "subAgentActivity" {
            ensure(item["kind"] != "interacted", AGENT_INTERACTION)?;
            let id = native_id(&p["threadId"])?;
            let receiver = native_id(&item["agentThreadId"])?;
            self.observe_receiver(id, receiver)?;
            match item["kind"].as_str() {
                Some("started") => self.mark_activity(id)?,
                Some("completed" | "interrupted") => {}
                _ => return Err("unknown native sub-agent activity".into()),
            }
            return Ok(());
        }
        let statuses: &[_] = match kind {
            "hook" => &["completed", "failed", "blocked", "stopped"],
            "fileChange" | "commandExecution" => &["completed", "failed", "declined"],
            "mcpToolCall" | "dynamicToolCall" | "imageGeneration" => &["completed", "failed"],
            "collabAgentToolCall" => &["completed", "failed", "interrupted"],
            _ => return Ok(()),
        };
        let id = native_id(&p["threadId"])?;
        if kind == "collabAgentToolCall" {
            ensure(
                !member(
                    &item["tool"],
                    &["sendMessage", "sendInput", "followupTask", "resumeAgent"],
                ),
                AGENT_INTERACTION,
            )?;
            let receivers = array(&item["receiverThreadIds"])?;
            for receiver in receivers {
                let receiver = native_id(receiver)?;
                self.observe_receiver(id, receiver)?;
            }
            if item["tool"] == "wait" {
                return Ok(());
            }
            if method == "item/completed"
                && item["tool"] == "spawnAgent"
                && item["status"] == "completed"
            {
                ensure(
                    !receivers.is_empty(),
                    "successful native spawn is missing its receiver",
                )?;
            }
        }
        let turn = if hook && p["turnId"].is_null() {
            None
        } else {
            Some(native_id(&p["turnId"])?.into())
        };
        ensure(text(&item["id"]), "invalid native write call ID")?;
        let key = (id.into(), turn, kind.into(), string(&item["id"])?.into());
        let started = if kind == "mcpToolCall" {
            let environment = &item["environmentId"];
            ensure(
                text(&item["server"])
                    && text(&item["tool"])
                    && (environment.is_null() || text(environment)),
                "invalid native MCP call identity",
            )?;
            WriteState::Mcp {
                server: string(&item["server"])?.into(),
                tool: string(&item["tool"])?.into(),
                environment: environment.as_str().map(str::to_owned),
            }
        } else if kind == "collabAgentToolCall" {
            WriteState::Collab(string(&item["tool"])?.into())
        } else {
            WriteState::Started
        };
        if method.ends_with("/started") {
            self.mark_activity(id)?;
            let status = match kind {
                "hook" => "running",
                "imageGeneration" => "in_progress",
                _ => "inProgress",
            };
            let state = if item["status"] == status
                && !self.writes.contains_key(&key)
                && (kind != "mcpToolCall" || item["result"].is_null() && item["error"].is_null())
            {
                started
            } else {
                WriteState::Uncertain
            };
            self.writes.insert(key, state);
        } else if self.writes.get(&key) == Some(&started)
            && member(&item["status"], statuses)
            && (kind != "mcpToolCall"
                || item["error"].is_null() && item["result"]["content"].is_array())
        {
            if kind == "mcpToolCall" {
                // Retain the call ID so a repeated lifecycle cannot settle again.
                self.writes.insert(key, WriteState::McpFinished);
            } else {
                self.writes.remove(&key);
            }
        } else {
            self.mark_activity(id)?;
            self.writes.insert(key, WriteState::Uncertain);
        }
        Ok(())
    }
    pub fn answer(&mut self, request: &Value, answers: &Value) -> Result<()> {
        self.drain()?;
        let id = request.to_string();
        let mut matches = self
            .requests
            .iter()
            .filter(|((_, key), question)| **question && key == &id);
        let key = matches
            .next()
            .ok_or("no pending native question with this ID")?
            .0
            .clone();
        ensure(matches.next().is_none(), "ambiguous native question ID")?;
        ensure(answers.is_object(), "answers must be an object")?;
        self.send(&json!({"id":request,"result":{"answers":answers}}))
            .map_err(|_| "native answer delivery unknown")?;
        self.requests.remove(&key);
        Ok(())
    }
    pub fn pages(&mut self, method: &str, params: Value) -> Result<Vec<Value>> {
        Ok(self.read_pages(method, params, None, None)?.0)
    }
    fn read_pages(
        &mut self,
        method: &str,
        mut params: Value,
        mut listing: Option<&mut FamilyListing>,
        mut archive_states: Option<&mut BTreeMap<String, &'static str>>,
    ) -> Result<(Vec<Value>, u64)> {
        let mut all = Vec::new();
        let mut cursors = BTreeSet::new();
        let mut first_page = None;
        loop {
            let (reply, sent_at) = self.rpc_reply(method, params.clone())?;
            let first_page = *first_page.get_or_insert(sent_at);
            if method == "thread/turns/list"
                && params.get("cursor").is_none()
                && rpc_error(&reply) == Some(-32600)
            {
                let id = string(&params["threadId"])?;
                if reply["error"]["message"]
                    == format!(
                        "thread {id} is not materialized yet; thread/turns/list is unavailable before first user message"
                    )
                    && self.roots.contains_key(id)
                    && self.submissions.get(id).is_none_or(|s| s.request == 0)
                {
                    let thread = self.require_loaded(id)?;
                    if thread["status"]["type"] == "idle"
                        && thread["ephemeral"] == false
                        && self.turns.keys().all(|(thread_id, _)| thread_id != id)
                    {
                        return Ok((all, first_page));
                    }
                }
            }
            let page = rpc_result(method, reply)?;
            let data = array(&page["data"])?;
            if let Some(listing) = listing.as_deref_mut() {
                let archived = params["archived"] == true;
                let root = params["ancestorThreadId"].as_str();
                let batch = params["includedThreadIds"].as_array();
                let mut first_conflict = None;
                let mut seen_after_conflict = BTreeSet::new();
                for thread in data {
                    let id = match native_id(&thread["id"]) {
                        Ok(id) if batch.is_none_or(|batch| batch.iter().any(|root| root == id)) => {
                            id
                        }
                        _ if first_conflict.is_some() => continue,
                        Ok(id) => {
                            return Err(format!(
                                "native archive listing returned a thread outside its root batch: {id}"
                            )
                            .into());
                        }
                        Err(error) => return Err(error),
                    };
                    let state = archive_states
                        .as_deref_mut()
                        .and_then(|states| states.get_mut(id));
                    let duplicate = listing.contains_key(id)
                        || first_conflict.is_some() && !seen_after_conflict.insert(id);
                    if root == Some(id)
                        || duplicate
                        || !archived && state.as_deref() == Some(&"archived")
                    {
                        if let Some(state) = state {
                            *state = "unknown";
                        }
                        first_conflict.get_or_insert(id);
                    }
                    if first_conflict.is_some() {
                        continue;
                    }
                    let frozen = self.check_frozen_thread(id, thread, true)?;
                    if frozen || root.is_some() {
                        self.observe_family_status(id, &thread["status"]["type"], sent_at)?;
                    }
                    listing.insert(id.into(), (thread.clone(), archived));
                }
                if let Some(id) = first_conflict {
                    return Err(format!("conflicting native thread listings for {id}").into());
                }
            } else {
                if method == "thread/turns/list"
                    && all.is_empty()
                    && let Some(turn) = data.first().filter(|turn| turn["status"] == "inProgress")
                {
                    let id = native_id(&params["threadId"])?;
                    let turn = native_id(&turn["id"])?;
                    // History sent after a known completion can still return a stale row.
                    if self.completed(id, turn).is_none_or(|(_, at)| at > sent_at) {
                        self.mark_active(id, Some(turn), sent_at)?;
                    }
                }
                all.extend(data.iter().cloned());
            }
            match page.get("nextCursor") {
                Some(Value::Null) => return Ok((all, first_page)),
                Some(Value::String(cursor))
                    if !cursor.is_empty() && cursors.insert(cursor.clone()) =>
                {
                    params["cursor"] = cursor.clone().into()
                }
                _ => return Err(format!("invalid {method} pagination").into()),
            }
        }
    }
    fn loaded_ids(&mut self) -> Result<Vec<String>> {
        let mut seen = BTreeSet::new();
        self.pages("thread/loaded/list", json!({}))?
            .into_iter()
            .map(|value| {
                let id = native_id(&value)?.to_owned();
                ensure(seen.insert(id.clone()), "duplicate loaded thread ID")?;
                Ok(id)
            })
            .collect()
    }
    fn loaded_threads(&mut self) -> Result<BTreeMap<String, ThreadRead>> {
        self.loaded_ids()?
            .into_iter()
            .map(|id| self.read_thread(&id).map(|reading| (id, reading)))
            .collect()
    }
    pub fn require_loaded(&mut self, root: &str) -> Result<Value> {
        ensure(
            self.loaded_ids()?.iter().any(|id| id == root),
            "loaded task root lost; cold resume/fork would reset its budget",
        )?;
        let (thread, _) = self.read_thread(root)?;
        self.check_loaded_root(root, &thread)?;
        self.known_threads.insert(root.into());
        Ok(thread)
    }
    fn check_loaded_root(&self, root: &str, thread: &Value) -> Result<()> {
        let expected = self.roots.get(root).ok_or("untracked native budget root")?;
        ensure(
            member(
                &thread["status"]["type"],
                &["idle", "active", "systemError"],
            ) && thread["ephemeral"] == false
                && parent_id(thread)?.is_none()
                && ["sessionId", "model", "reasoningEffort", "cwd"]
                    .iter()
                    .all(|key| thread[key] == expected[key]),
            "loaded task root identity or model/effort changed; budget continuity is unknown",
        )
    }
    fn listed_roots(
        &mut self,
        roots: &[String],
        archived: bool,
        listing: &mut FamilyListing,
        states: &mut BTreeMap<String, &'static str>,
    ) -> Result<()> {
        self.read_pages(
            "thread/list",
            json!({
                "includedThreadIds": roots,
                "archived": archived,
                "modelProviders": [],
                "sourceKinds": [
                    "cli", "vscode", "exec", "appServer", "subAgent", "subAgentReview",
                    "subAgentCompact", "subAgentThreadSpawn", "subAgentOther", "unknown"
                ],
            }),
            Some(listing),
            Some(states),
        )?;
        Ok(())
    }
    fn check_frozen_membership(
        &self,
        id: &str,
        parent: Option<&str>,
        session: &str,
        started: bool,
    ) -> Result<Option<&FrozenThread>> {
        let frozen = self.frozen_members.get(id);
        if let Some(facts) = frozen {
            ensure(
                !started && facts.parent_thread_id.as_deref() == parent,
                format!(
                    "new or changed native member {id} after freeze of {}",
                    facts.root
                ),
            )?;
        }
        for (root, expected) in &self.roots {
            if !self.frozen_members.contains_key(root) {
                continue;
            }
            let related = session == expected["sessionId"]
                || parent.is_some_and(|p| {
                    p == root
                        || self
                            .frozen_members
                            .get(p)
                            .is_some_and(|facts| &facts.root == root)
                });
            ensure(
                !related || frozen.is_some_and(|facts| &facts.root == root),
                format!("new or changed native member {id} after freeze of {root}"),
            )?;
        }
        Ok(frozen)
    }
    fn check_frozen_thread(&self, id: &str, thread: &Value, listed: bool) -> Result<bool> {
        let session = native_id(&thread["sessionId"])?;
        let Some(facts) = self.check_frozen_membership(id, parent_id(thread)?, session, false)?
        else {
            return Ok(false);
        };
        let unloaded = thread["status"]["type"] == "notLoaded";
        // List enrichment leaves the stored session ID equal to the thread ID even when loaded.
        let session_matches = if unloaded {
            session == id
        } else {
            session == facts.session_id || listed && session == id
        };
        ensure(
            session_matches
                && thread["cwd"] == facts.cwd
                && thread["ephemeral"] == false
                && (unloaded
                    || id != facts.root
                    || ["model", "reasoningEffort"]
                        .iter()
                        .all(|field| thread[field] == self.roots[id][field])),
            format!("unverified task ownership or settings for native thread {id}"),
        )?;
        Ok(true)
    }
    fn listed_family(
        &mut self,
        root: &str,
        mut archive_states: Option<&mut BTreeMap<String, &'static str>>,
    ) -> Result<FamilyListing> {
        let mut members = BTreeMap::new();
        for archived in [false, true] {
            self.read_pages(
                "thread/list",
                json!({"ancestorThreadId":root,"archived":archived}),
                Some(&mut members),
                archive_states.as_deref_mut(),
            )?;
        }
        if let Some(states) = archive_states {
            let required = self
                .frozen_members
                .iter()
                .filter(|(id, facts)| id.as_str() != root && facts.root == root)
                .map(|(id, _)| id);
            require_archive_listing(required, &members, states)?;
        }
        Ok(members)
    }
    fn observe_family_status(&mut self, id: &str, status: &Value, sent_at: u64) -> Result<()> {
        match status.as_str() {
            Some("notLoaded") => {
                ensure(
                    self.archive_deadline.is_none()
                        || self.unloaded.contains(id)
                        || self.archive_unloads.contains(id),
                    format!("unexpected native unload during archive for {id}"),
                )?;
                ensure(
                    self.frozen_members.contains_key(id)
                        && !self.activity.contains_key(id)
                        && (!self.roots.contains_key(id) || self.archive_unloads.contains(id)),
                    format!("native thread {id} unloaded before its freeze was confirmed"),
                )?;
                self.unloaded.insert(id.into());
                Ok(())
            }
            Some("idle" | "systemError") if self.unloaded.contains(id) => {
                Err(format!("conflicting native load state for {id}").into())
            }
            Some("idle") => Ok(()),
            Some("active") => self.mark_active(id, None, sent_at),
            Some("systemError") => self.mark_system_error(id),
            _ => Err(format!("unknown native thread status for {id}").into()),
        }
    }
    fn discover(
        &mut self,
        root: &str,
        listed: &FamilyListing,
    ) -> Result<BTreeMap<String, ThreadRead>> {
        let mut live = self.loaded_threads()?;
        let observed = self.observed_threads().cloned().collect::<BTreeSet<_>>();
        for id in observed {
            if !live.contains_key(&id)
                && !self.frozen_members.contains_key(&id)
                && !self.roots.contains_key(&id)
            {
                let thread = self.read_thread(&id)?;
                ensure(
                    thread.0["status"]["type"] != "notLoaded",
                    "observed native activity has no verified loaded thread",
                )?;
                live.insert(id, thread);
            }
        }
        let session = native_id(&self.roots[root]["sessionId"])?.to_owned();
        let mut ids: BTreeSet<String> = listed.keys().cloned().collect();
        ids.insert(root.into());
        ids.extend(
            self.frozen_members
                .iter()
                .filter(|(_, f)| f.root == root)
                .map(|(id, _)| id.clone()),
        );
        loop {
            let before = ids.len();
            let related = |parent: Option<&str>, owner: &str| {
                owner == session || parent.is_some_and(|id| ids.contains(id))
            };
            let mut extra = Vec::new();
            for (id, (parent, owner)) in &self.announced {
                if related(parent.as_deref(), owner) {
                    extra.push(id.clone());
                }
            }
            for (id, (thread, _)) in &live {
                if related(parent_id(thread)?, native_id(&thread["sessionId"])?) {
                    extra.push(id.clone());
                }
            }
            ids.extend(extra);
            if before == ids.len() {
                break;
            }
        }
        let mut family = BTreeMap::new();
        for id in &ids {
            let reading = if let Some(reading) = live.remove(id) {
                reading
            } else {
                ensure(
                    id != root || self.archive_unloads.contains(id),
                    "loaded task root lost; cold resume/fork would reset its budget",
                )?;
                self.read_thread(id)?
            };
            let thread = &reading.0;
            if thread["status"]["type"] == "notLoaded" {
                ensure(
                    self.frozen_members.get(id).is_some_and(|f| f.root == root)
                        && thread["sessionId"] == *id,
                    format!("native thread {id} unloaded before its freeze was confirmed"),
                )?;
            } else {
                ensure(
                    !self.unloaded.contains(id) && thread["sessionId"] == session,
                    format!(
                        "native thread {id} is outside the registered session or unloaded before its freeze was confirmed"
                    ),
                )?;
            }
            ensure(
                thread["ephemeral"] == false
                    && if id == root {
                        parent_id(thread)?.is_none()
                            && thread["cwd"] == self.roots[root]["cwd"]
                            && (self.unloaded.contains(id)
                                || ["model", "reasoningEffort"]
                                    .iter()
                                    .all(|field| thread[field] == self.roots[root][field]))
                    } else {
                        parent_id(thread)?.is_some_and(|p| ids.contains(p))
                    },
                format!("unverified task ownership or settings for native thread {id}"),
            )?;
            if let Some((listed, _)) = listed.get(id) {
                ensure(
                    (listed["sessionId"] == *id || listed["sessionId"] == session)
                        && ["parentThreadId", "cwd", "ephemeral"]
                            .iter()
                            .all(|field| listed[field] == thread[field]),
                    format!("native family listing conflicts with thread identity for {id}"),
                )?;
            }
            family.insert(id.clone(), reading);
        }
        for id in &ids {
            self.check_announced_member(root, id, &family[id].0)?;
            let mut ancestor = id.as_str();
            for _ in 0..ids.len() {
                if ancestor == root {
                    break;
                }
                ancestor = parent_id(&family[ancestor].0)?.unwrap();
            }
            ensure(
                ancestor == root,
                format!("native parent chain for {id} does not reach {root}"),
            )?;
        }
        self.known_threads = family.keys().chain(live.keys()).cloned().collect();
        Ok(family)
    }
    fn check_announced_member(&self, root: &str, id: &str, thread: &Value) -> Result<()> {
        if let Some((parent, session)) = self.announced.get(id) {
            ensure(
                parent.as_deref() == parent_id(thread)?
                    && self.roots[root]["sessionId"] == session.as_str(),
                format!("native thread announcement conflicts with family identity for {id}"),
            )?;
        }
        Ok(())
    }
    fn group(
        &mut self,
        root: &str,
        archive_states: Option<&mut BTreeMap<String, &'static str>>,
    ) -> Result<BTreeMap<String, ThreadRead>> {
        let listed = self.listed_family(root, archive_states)?;
        self.discover(root, &listed)
    }
    fn read_thread(&mut self, id: &str) -> Result<ThreadRead> {
        let (reply, sent_at) = self.rpc_reply("thread/read", json!({"threadId":id}))?;
        let mut reply = rpc_result("thread/read", reply)?;
        let thread = &reply["thread"];
        ensure(
            thread["id"] == id,
            format!("native read returned a different thread for {id}"),
        )?;
        let status = &thread["status"]["type"];
        ensure(
            status == "notLoaded" || !self.unloaded.contains(id),
            format!("conflicting native load state for {id}"),
        )?;
        if self.check_frozen_thread(id, thread, false)?
            || status == "active"
            || self
                .roots
                .values()
                .any(|root| root["sessionId"] == thread["sessionId"])
        {
            self.observe_family_status(id, status, sent_at)?;
        }
        Ok((reply["thread"].take(), sent_at))
    }
    fn reread_member(&mut self, id: &str, expected: &Value) -> Result<ThreadRead> {
        let reading = self.read_thread(id)?;
        if self.roots.contains_key(id) && reading.0["status"]["type"] != "notLoaded" {
            self.check_loaded_root(id, &reading.0)?;
        }
        ensure(
            ["sessionId", "parentThreadId", "cwd", "ephemeral"]
                .iter()
                .all(|field| reading.0[field] == expected[field]),
            format!("native thread identity changed while stopping {id}"),
        )?;
        Ok(reading)
    }
    fn history(&mut self, id: &str) -> Result<TurnHistory> {
        let mut seen = BTreeSet::new();
        let (rows, sent_at) = self.read_pages(
            "thread/turns/list",
            json!({"threadId":id,"itemsView":"notLoaded"}),
            None,
            None,
        )?;
        self.drain()?;
        let turns = rows
            .iter()
            .enumerate()
            .map(|(index, turn)| {
                let turn_id = native_id(&turn["id"])?;
                let status = string(&turn["status"])?;
                ensure(
                    seen.insert(turn_id.to_owned()) && (status == "inProgress" || terminal(status)),
                    format!("duplicate or unknown native turn for {id}"),
                )?;
                ensure(
                    index == 0 || status != "inProgress",
                    "multiple or non-latest active native turns",
                )?;
                ensure(
                    status == "inProgress"
                        || self
                            .completed(id, turn_id)
                            .is_none_or(|(known, _)| known == status),
                    format!("conflicting native terminal status for {id}"),
                )?;
                Ok((turn_id.to_owned(), status.to_owned()))
            })
            .collect::<Result<_>>()?;
        Ok((turns, sent_at))
    }
    fn verify_history(&self, id: &str, history: &FrozenThread) -> Result<()> {
        if self.roots.contains_key(id) {
            let submitted = self
                .submissions
                .get(id)
                .and_then(|submission| submission.turn.as_ref());
            ensure(
                match (self.submissions.get(id), submitted, &history.latest_turn_id) {
                    (None | Some(Submission { request: 0, .. }), None, None) => true,
                    (Some(_), Some(expected), Some(turn)) => {
                        expected == turn && self.completed(id, turn).is_some()
                    }
                    _ => false,
                },
                format!("latest native history has no matching submission and completion for {id}"),
            )?;
        }
        for ((_, turn), cached) in self.turns.iter().filter(|((thread, _), _)| thread == id) {
            ensure(
                if !cached.status.is_empty() {
                    cached.completed_at.is_some() && history.turns.get(turn) == Some(&cached.status)
                } else {
                    cached.report_id.is_none() || history.turns.contains_key(turn)
                },
                format!("notification conflicts with terminal history for {id}"),
            )?;
        }
        Ok(())
    }
    fn completed(&self, thread: &str, turn: &str) -> Option<(&str, u64)> {
        let turn = self.turns.get(&(thread.into(), turn.into()))?;
        Some((&turn.status, turn.completed_at?))
    }
    fn stop_after(&self, id: &str, turn: &str, boundary: u64) -> Option<u64> {
        let (_, at) = self.completed(id, turn)?;
        (at > boundary).then_some(at)
    }
    fn required_stop(&self, id: &str, latest: Option<&str>) -> Option<u64> {
        let mut required = if !self.roots.contains_key(id)
            || self.submissions.get(id).is_some_and(|s| s.request != 0)
        {
            self.completed(id, latest?)?.1
        } else {
            0
        };
        for (turn, boundary) in self.pending_active.get(id).into_iter().flatten() {
            let turn = turn.as_deref().or(latest)?;
            required = required.max(self.stop_after(id, turn, *boundary)?);
        }
        Some(required)
    }
    fn latest_activity_stop(&self, id: &str, latest: &str) -> Option<u64> {
        let activity = self.pending_active.get(id)?;
        if let Some(boundary) = activity.get(&Some(latest.into())) {
            return self.stop_after(id, latest, *boundary);
        }
        // Thread-only activity cannot distinguish completions of different turns.
        let boundary = *activity.get(&None)?;
        let stop = self.stop_after(id, latest, boundary)?;
        (!self.turns.iter().any(|((thread, turn), result)| {
            thread == id && turn != latest && result.completed_at.is_some_and(|at| at > boundary)
        }))
        .then_some(stop)
    }
    fn failed_submission(&self, id: &str) -> bool {
        self.submissions
            .get(id)
            .and_then(|submission| submission.turn.as_deref())
            .is_some_and(|turn| matches!(self.completed(id, turn), Some(("failed", _))))
    }
    fn quiescent(
        &self,
        root: &str,
        id: &str,
        (thread, read_at): &ThreadRead,
        (turns, history_at): &TurnHistory,
    ) -> Result<Option<FrozenThread>> {
        let state = &thread["status"]["type"];
        let latest = turns.first().map(|(turn, _)| turn.as_str());
        if state == "active"
            || turns
                .first()
                .is_some_and(|(_, status)| status == "inProgress")
            || self
                .required_stop(id, latest)
                .is_none_or(|at| at > *read_at.min(history_at))
        {
            return Ok(None);
        }
        let failed_root = id == root
            && turns.first().is_some_and(|(turn, status)| {
                status == "failed" && matches!(self.completed(id, turn), Some(("failed", _)))
            });
        ensure(
            (!self.system_errors.contains(id) || failed_root)
                && (state == "idle"
                    || state == "notLoaded" && self.unloaded.contains(id)
                    || state == "systemError" && failed_root),
            format!(
                "native quiescence unknown for {} {id}: state {}",
                if id == root { "root" } else { "descendant" },
                ["idle", "notLoaded", "systemError"]
                    .into_iter()
                    .find(|s| state == *s)
                    .unwrap_or("unknown"),
            ),
        )?;
        let facts = FrozenThread {
            root: root.into(),
            parent_thread_id: parent_id(thread)?.map(str::to_owned),
            session_id: native_id(&self.roots[root]["sessionId"])?.into(),
            cwd: string(&thread["cwd"])?.into(),
            latest_turn_id: latest.map(str::to_owned),
            turns: turns.iter().cloned().collect(),
            loaded: state != "notLoaded",
        };
        self.verify_history(id, &facts)?;
        Ok(Some(facts))
    }
    fn confirm_terminal(
        &mut self,
        root: &str,
        id: &str,
        turn: &str,
        reading: &ThreadRead,
        previous_turns: &[(String, String)],
    ) -> Result<FrozenThread> {
        let (expected, read_at) = reading;
        let mut original: BTreeMap<_, _> = previous_turns
            .iter()
            .map(|(id, status)| (id.as_str(), status.as_str()))
            .collect();
        let initial_status = original.remove(turn);
        let mut target_seen = initial_status.is_some();
        let mut terminal_status = initial_status
            .filter(|status| terminal(status))
            .map(str::to_owned);
        let mut reuse_read = expected["status"]["type"] != "active"
            && self
                .required_stop(id, Some(turn))
                .is_some_and(|at| at <= *read_at);
        let mut retried = false;
        let mut refreshed = false;
        loop {
            let fresh;
            let reading = if reuse_read {
                reuse_read = false;
                reading
            } else {
                fresh = self.reread_member(id, expected)?;
                &fresh
            };
            let history = self.history(id)?;
            let mut current: BTreeMap<_, _> = history
                .0
                .iter()
                .map(|(id, status)| (id.as_str(), status.as_str()))
                .collect();
            let target_status = current.remove(turn);
            ensure(
                current == original
                    && terminal_status
                        .as_deref()
                        .is_none_or(|status| target_status == Some(status)),
                format!("native terminal history changed while stopping {id}"),
            )?;
            if terminal_status.is_none()
                && let Some(status) = target_status.filter(|status| terminal(status))
            {
                terminal_status = Some(status.to_owned());
            }
            let latest = history.0.first().map(|(id, _)| id.as_str());
            ensure(
                latest == Some(turn) || latest.is_none() && !target_seen,
                "native active turn changed",
            )?;
            target_seen |= latest.is_some();
            if latest.is_some()
                && let Some(facts) = self.quiescent(root, id, reading, &history)?
            {
                return Ok(facts);
            }
            // A completion in flight requires a new read and full history.
            if !refreshed
                && self
                    .required_stop(id, Some(turn))
                    .is_some_and(|at| at > reading.1.min(history.1))
            {
                refreshed = true;
                continue;
            }
            ensure(
                !retried,
                format!("native terminal notification or history remains unconfirmed for {id}"),
            )?;
            retried = true;
        }
    }
    fn stop_member(&mut self, root: &str, id: &str, reading: &ThreadRead) -> Result<FrozenThread> {
        let history = self.history(id)?;
        let (turns, _) = &history;
        let thread = &reading.0;
        let mut current = reading;
        let reread;
        if let Some((turn, status)) = turns.first()
            && status == "inProgress"
        {
            let submitted = self.submissions.get(id).and_then(|s| s.turn.as_ref());
            ensure(
                id != root || submitted == Some(turn),
                "unverified active native turn",
            )?;
            if thread["status"]["type"] == "idle" && self.completed(id, turn).is_none() {
                reread = self.reread_member(id, thread)?;
                current = &reread;
            }
            self.drain()?;
            if self.completed(id, turn).is_none() && current.0["status"]["type"] == "active" {
                self.check_announced_member(root, id, thread)?;
                let (reply, _) =
                    self.rpc_reply("turn/interrupt", json!({"threadId":id,"turnId":turn}))?;
                if rpc_error(&reply) != Some(-32600)
                    || reply["error"]["message"] != "no active turn to interrupt"
                {
                    ensure(
                        rpc_result("turn/interrupt", reply)?
                            .as_object()
                            .is_some_and(|r| r.is_empty()),
                        "malformed native turn/interrupt response",
                    )?;
                }
            }
        }
        let facts = match self.quiescent(root, id, current, &history)? {
            Some(facts) => facts,
            None => {
                let turn = self
                    .submissions
                    .get(id)
                    .and_then(|s| s.turn.clone())
                    .or_else(|| turns.first().map(|(turn, _)| turn.clone()))
                    .ok_or("native thread has no identifiable turn")?;
                self.confirm_terminal(root, id, &turn, current, turns)?
            }
        };
        if !facts.loaded {
            return Ok(facts);
        }
        let terminals = self.pages("thread/backgroundTerminals/list", json!({"threadId":id}))?;
        for terminal in &terminals {
            let process = native_id(&terminal["processId"])?;
            self.drain()?;
            self.check_announced_member(root, id, thread)?;
            let result = self.rpc(
                "thread/backgroundTerminals/terminate",
                json!({"threadId":id,"processId":process}),
            )?;
            ensure(
                result["terminated"] == true,
                format!(
                    "background terminal termination was not confirmed for {id}; freeze is unknown"
                ),
            )?;
            let stop = self.note_stop();
            self.last_stop.insert(id.into(), stop);
        }
        Ok(facts)
    }
    fn snapshot(
        &mut self,
        root: &str,
        family: &BTreeMap<String, ThreadRead>,
        previous: Option<&BTreeMap<String, FrozenThread>>,
    ) -> Result<BTreeMap<String, FrozenThread>> {
        let mut snapshot = BTreeMap::new();
        for (id, thread) in family {
            let history = self.history(id)?;
            let facts = self
                .quiescent(root, id, thread, &history)?
                .ok_or_else(|| format!("unconfirmed native activity in group {root} for {id}"))?;
            ensure(
                previous
                    .unwrap_or(&self.frozen_members)
                    .get(id)
                    .is_some_and(|was| {
                        was.root == facts.root
                            && was.parent_thread_id == facts.parent_thread_id
                            && was.session_id == facts.session_id
                            && was.cwd == facts.cwd
                            && was.latest_turn_id == facts.latest_turn_id
                            && was.turns == facts.turns
                            && (!facts.loaded || was.loaded)
                    }),
                format!("native membership, history or freeze changed for {root}"),
            )?;
            ensure(
                !facts.loaded
                    || self
                        .pages("thread/backgroundTerminals/list", json!({"threadId":id}))?
                        .is_empty(),
                format!("native thread {id} still has background terminals"),
            )?;
            snapshot.insert(id.clone(), facts);
        }
        Ok(snapshot)
    }
    fn check_group(&self, root: &str, snapshot: &BTreeMap<String, FrozenThread>) -> Result<()> {
        self.check_observed_ownership()?;
        ensure(
            !self.system_errors.contains(root) || self.failed_submission(root),
            format!("native quiescence unknown for root {root}: state systemError"),
        )?;
        ensure(
            self.requests
                .keys()
                .all(|(thread, _)| thread.as_ref().is_some_and(|id| !snapshot.contains_key(id))),
            format!("pending native request in or without verified ownership for {root}"),
        )?;
        ensure(
            self.writes.iter().all(|((id, _, _, _), state)| {
                *state == WriteState::McpFinished || !snapshot.contains_key(id)
            }),
            format!("unfinished or uncertain native write in group {root}"),
        )?;
        ensure(
            self.receivers
                .iter()
                .all(|(from, to)| !snapshot.contains_key(from) || snapshot.contains_key(to)),
            format!("unverified native agent tool receiver in group {root}"),
        )?;
        for (id, member) in snapshot {
            self.verify_history(id, member)?;
            ensure(
                self.required_stop(id, member.latest_turn_id.as_deref())
                    .is_some(),
                format!("unconfirmed native activity in group {root}"),
            )?;
        }
        ensure(
            self.announced.iter().all(|(id, (parent, session))| {
                if let Some(member) = snapshot.get(id) {
                    member.parent_thread_id == *parent && member.session_id == *session
                } else {
                    self.roots[root]["sessionId"] != session.as_str()
                        && parent.as_ref().is_none_or(|p| !snapshot.contains_key(p))
                }
            }),
            format!("new or changed native member in group {root}"),
        )
    }
    pub fn check_observed_ownership(&self) -> Result<()> {
        ensure(
            self.requests.keys().all(|(thread, _)| thread.is_some()),
            "pending native request without verified ownership",
        )?;
        ensure(
            self.observed_threads()
                .chain(self.announced.keys())
                .all(|id| self.known_threads.contains(id) || self.frozen_members.contains_key(id)),
            "observed native activity has no verified thread",
        )
    }
    pub fn freeze(&mut self, root: &str) -> Result<(BTreeMap<String, FrozenThread>, u64)> {
        if self.frozen_members.contains_key(root) {
            return Ok((self.recheck(root, None)?, 0));
        }
        let mut family = self.group(root, None)?;
        let mut stopped = BTreeMap::new();
        let mut before = BTreeMap::new();
        loop {
            for (id, thread) in &family {
                if !stopped.contains_key(id) {
                    let (facts, activity) = if let Some(facts) = self.frozen_members.get(id) {
                        (facts.clone(), None)
                    } else {
                        (
                            self.stop_member(root, id, thread)?,
                            self.activity.get(id).copied(),
                        )
                    };
                    stopped.insert(id.clone(), facts);
                    before.insert(id.clone(), activity);
                }
            }
            let after = self.group(root, None)?;
            if !family.keys().eq(after.keys()) {
                ensure(
                    family.keys().all(|id| after.contains_key(id)),
                    "native member disappeared before freeze",
                )?;
                family = after;
                continue;
            }
            let snapshot = self.snapshot(root, &after, Some(&stopped))?;
            let last = self.group(root, None)?;
            self.drain()?;
            if !snapshot.keys().eq(last.keys()) {
                ensure(
                    snapshot.keys().all(|id| last.contains_key(id)),
                    "native member disappeared before freeze",
                )?;
                family = last;
                continue;
            }
            self.check_group(root, &snapshot)?;
            for (id, facts) in &snapshot {
                let thread = &last[id].0;
                ensure(
                    before[id] == self.activity.get(id).copied()
                        && facts.loaded == !self.unloaded.contains(id)
                        && facts.parent_thread_id.as_deref() == parent_id(thread)?
                        && thread["cwd"] == facts.cwd,
                    format!("native activity or identity changed during freeze for {id}"),
                )?;
                if facts.loaded {
                    ensure(
                        thread["status"]["type"] == "idle"
                            || id == root
                                && thread["status"]["type"] == "systemError"
                                && self.failed_submission(id),
                        format!("native activity changed during freeze for {id}"),
                    )?;
                }
            }
            // Attribute stops only after ownership, notifications and history agree.
            let last_stop = snapshot
                .iter()
                .filter_map(|(id, facts)| {
                    self.latest_activity_stop(id, facts.latest_turn_id.as_deref()?)
                })
                .chain(
                    snapshot
                        .keys()
                        .filter_map(|id| self.last_stop.get(id).copied()),
                )
                .max()
                .unwrap_or_default();
            self.pending_active
                .retain(|id, _| !snapshot.contains_key(id));
            // Any activity recorded after this point invalidates the saved freeze.
            self.activity.retain(|id, _| !snapshot.contains_key(id));
            self.frozen_members.extend(
                snapshot
                    .iter()
                    .map(|(id, facts)| (id.clone(), facts.clone())),
            );
            self.credit_pending_cancels(root, last_stop);
            return Ok((snapshot, last_stop));
        }
    }
    fn recheck(
        &mut self,
        root: &str,
        archive_states: Option<&mut BTreeMap<String, &'static str>>,
    ) -> Result<BTreeMap<String, FrozenThread>> {
        let group = self.group(root, archive_states)?;
        let snapshot = self.snapshot(root, &group, None)?;
        self.drain()?;
        self.check_group(root, &snapshot)?;
        ensure(
            self.frozen_members
                .iter()
                .filter(|(_, f)| f.root == root)
                .count()
                == snapshot.len(),
            format!("native membership, history or freeze changed for {root}"),
        )?;
        Ok(snapshot)
    }
    pub fn close_snapshot(&mut self) -> Result<BTreeMap<String, FrozenThread>> {
        let mut snapshot = BTreeMap::new();
        for root in self.roots.keys().cloned().collect::<Vec<_>>() {
            for (id, facts) in self.recheck(&root, None)? {
                ensure(
                    snapshot.insert(id, facts).is_none(),
                    "native thread belongs to multiple task roots",
                )?;
            }
        }
        Ok(snapshot)
    }
    fn archive_inventory(
        &mut self,
        frozen: &BTreeMap<String, FrozenThread>,
        states: &mut BTreeMap<String, &'static str>,
        unlisted: &mut BTreeSet<String>,
    ) -> Result<()> {
        let mut found = BTreeMap::new();
        let roots: Vec<_> = self.roots.keys().cloned().collect();
        for batch in roots.chunks(100) {
            for archived in [false, true] {
                self.listed_roots(batch, archived, &mut found, states)?;
            }
            let required = batch.iter().filter(|id| !unlisted.contains(*id));
            require_archive_listing(required, &found, states)?;
        }
        unlisted.retain(|id| !found.contains_key(id));
        for root in roots {
            let listed = self.listed_family(&root, Some(states))?;
            let family = self.discover(&root, &listed)?;
            ensure(
                frozen.values().filter(|f| f.root == root).count() == family.len(),
                format!("native archive family changed for {root}"),
            )?;
            for (id, (thread, _)) in family {
                let facts = frozen.get(&id).ok_or("new native member during archive")?;
                let state = &thread["status"]["type"];
                let failed_root = id == root && self.failed_submission(&id);
                ensure(
                    facts.root == root
                        && facts.parent_thread_id.as_deref() == parent_id(&thread)?
                        && facts.cwd == thread["cwd"]
                        && (state == "notLoaded"
                            || facts.loaded
                                && (state == "idle" || state == "systemError" && failed_root)),
                    format!("native archive ownership or activity changed for {id}"),
                )?;
            }
            for (id, row) in listed {
                ensure(
                    found.insert(id, row).is_none(),
                    "conflicting native archive family",
                )?;
            }
        }
        remaining(self.archive_deadline.unwrap())?;
        states.extend(
            found
                .into_iter()
                .map(|(id, (_, archived))| (id, if archived { "archived" } else { "unarchived" })),
        );
        self.archive_unloads.retain(|id| self.unloaded.contains(id));
        Ok(())
    }
    pub fn archive(
        &mut self,
        frozen: &BTreeMap<String, FrozenThread>,
        states: &mut BTreeMap<String, &'static str>,
        requests: &mut BTreeMap<String, &'static str>,
    ) -> Result<()> {
        self.archive_deadline = Some(Instant::now() + Duration::from_secs(30));
        let stdin = self.stdin.as_ref().ok_or("native connection is closed")?;
        let flags = OFlag::from_bits_truncate(fcntl(stdin, FcntlArg::F_GETFL)?);
        fcntl(stdin, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;

        // A fresh persistent root is absent until its first turn or explicit archive.
        let mut unlisted: BTreeSet<_> = frozen
            .iter()
            .filter(|(id, f)| self.roots.contains_key(*id) && f.loaded && f.turns.is_empty())
            .map(|(id, _)| id.clone())
            .collect();
        self.archive_inventory(frozen, states, &mut unlisted)?;
        let mut rejection = None;
        for round in 0..2 {
            if round == 1 {
                for root in self.roots.keys().cloned().collect::<Vec<_>>() {
                    self.recheck(&root, Some(states))?;
                }
                self.archive_inventory(frozen, states, &mut unlisted)?;
            }
            let mut pending: BTreeSet<_> = states
                .iter()
                .filter(|(_, state)| **state != "archived")
                .map(|(id, _)| id.clone())
                .collect();
            while let Some(id) = pending
                .iter()
                .min_by_key(|id| {
                    let depth = lineage(frozen, id).count();
                    // A parent can unload a child without archiving it.
                    if round == 1 || unlisted.contains(*id) {
                        (false, frozen.len() - depth)
                    } else {
                        (true, depth)
                    }
                })
                .cloned()
            {
                self.drain()?;
                for (member, state) in states.iter_mut() {
                    if lineage(frozen, member).any(|p| p == id) {
                        self.archive_unloads.insert(member.clone());
                        pending.remove(member);
                        unlisted.remove(member);
                        if *state != "archived" {
                            *state = "unknown";
                        }
                    }
                }
                requests.insert(id.clone(), "unknown");
                let (reply, _) = self.rpc_reply("thread/archive", json!({"threadId":id}))?;
                if let Some(code) = rpc_error(&reply) {
                    requests.insert(id.clone(), "rejected");
                    rejection = Some(format!(
                        "native thread/archive for {id} rejected (code {code})"
                    ));
                } else {
                    ensure(
                        rpc_result("thread/archive", reply)?.is_object(),
                        "malformed native archive response",
                    )?;
                    requests.insert(id.clone(), "acknowledged");
                }
                self.archive_inventory(frozen, states, &mut unlisted)?;
                pending.retain(|member| states[member] != "archived");
            }
            self.drain()?;
            if states.values().all(|state| *state == "archived") {
                return Ok(());
            }
        }
        Err(rejection
            .unwrap_or_else(|| "native archive left unarchived threads".into())
            .into())
    }
    pub fn shutdown(mut self) -> Value {
        self.stdin.take();
        let mut exit = self.wait_child(Duration::from_secs(5));
        let mut killed = None;
        if matches!(exit, Ok(None)) {
            killed = Some(self.child.kill());
            exit = self.wait_child(Duration::from_millis(250));
        }
        // The launcher can exit while its App Server still holds stdout open.
        if matches!(exit, Ok(Some(_)))
            && (!self.stdout_reader.is_finished() || !matches!(self.stdout_reader.join(), Ok(true)))
        {
            return json!({"status":"unknown","error":"App Server stdout closure could not be confirmed"});
        }
        match exit {
            Ok(Some(status)) if status.success() => json!({"status":"exited"}),
            Ok(Some(status)) if matches!(killed, Some(Ok(()))) => {
                json!({"status":"terminated","exit":status.to_string()})
            }
            Ok(Some(status)) => json!({"status":"failed","error":status.to_string()}),
            Err(error) => json!({"status":"unknown","error":error.to_string()}),
            Ok(None) => json!({"status":"unknown","error":killed.and_then(|result| result.err())
                .map_or_else(|| "App Server exit could not be confirmed".into(), |error| error.to_string())}),
        }
    }
    fn wait_child(&mut self, window: Duration) -> io::Result<Option<ExitStatus>> {
        let deadline = Instant::now() + window;
        loop {
            let result = self.child.try_wait()?;
            let delay = deadline.saturating_duration_since(Instant::now());
            if delay.is_zero() || result.is_some() && self.stdout_reader.is_finished() {
                return Ok(result);
            }
            thread::sleep(delay.min(Duration::from_millis(10)));
        }
    }
}
fn rpc_result(method: &str, mut reply: Value) -> Result<Value> {
    if let Some(code) = rpc_error(&reply) {
        return Err(format!("native {method} rejected (code {code})").into());
    }
    ensure(
        rpc_success(&reply),
        format!("malformed native {method} response"),
    )?;
    Ok(reply["result"].take())
}

fn rpc_success(reply: &Value) -> bool {
    keys(reply, &["id", "result"], &["jsonrpc"]) && reply.get("jsonrpc").is_none_or(|v| v == "2.0")
}

fn rpc_error(reply: &Value) -> Option<i64> {
    let error = &reply["error"];
    if keys(reply, &["id", "error"], &["jsonrpc"])
        && reply.get("jsonrpc").is_none_or(|v| v == "2.0")
        && keys(error, &["code", "message"], &["data"])
        && error["message"].is_string()
    {
        error["code"].as_i64()
    } else {
        None
    }
}

fn native_id(value: &Value) -> Result<&str> {
    let id = string(value)?;
    ensure(
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "invalid native identifier",
    )?;
    Ok(id)
}

fn parent_id(thread: &Value) -> Result<Option<&str>> {
    match thread.get("parentThreadId") {
        Some(Value::Null) => Ok(None),
        Some(parent) => native_id(parent).map(Some),
        None => Err("native parent identity is missing".into()),
    }
}

fn terminal(status: &str) -> bool {
    matches!(status, "completed" | "interrupted" | "failed")
}

fn native_error(error: &Value) -> Value {
    if error.is_null() {
        return Value::Null;
    }
    let info = &error["codexErrorInfo"];
    let tagged = [
        "httpConnectionFailed",
        "responseStreamConnectionFailed",
        "responseStreamDisconnected",
        "responseTooManyFailedAttempts",
        "activeTurnNotSteerable",
    ];
    let code = info
        .as_str()
        .filter(|code| {
            tagged.contains(code)
                || matches!(
                    *code,
                    "contextWindowExceeded"
                        | "sessionBudgetExceeded"
                        | "usageLimitExceeded"
                        | "apiKeySpendLimitExceeded"
                        | "projectSpendLimitExceeded"
                        | "organizationSpendLimitExceeded"
                        | "rateLimitExceeded"
                        | "flexUnavailable"
                        | "serverOverloaded"
                        | "modelNotFound"
                        | "policyCapacityUnavailable"
                        | "inferenceHookDenied"
                        | "cyberPolicy"
                        | "bioPolicy"
                        | "misalignmentPolicyViolation"
                        | "tooManyDenials"
                        | "internalServerError"
                        | "unauthorized"
                        | "badRequest"
                        | "threadRollbackFailed"
                        | "sandboxError"
                        | "other"
                )
        })
        .or_else(|| {
            info.as_object()
                .filter(|fields| fields.len() == 1)
                .and_then(|fields| fields.keys().next().map(String::as_str))
                .filter(|code| tagged.contains(code))
        })
        .unwrap_or("unknown");
    let mut result = json!({"codexErrorInfo":code});
    // The App Server exposes these two timeouts as Other.
    if code == "other" {
        match error["message"].as_str() {
            Some("request timed out") => result["message"] = "request timed out".into(),
            Some("timeout waiting for child process to exit") => {
                result["message"] = "timeout waiting for child process to exit".into();
            }
            _ => {}
        }
    }
    result
}

fn require_archive_listing<'a>(
    required: impl Iterator<Item = &'a String>,
    listed: &FamilyListing,
    states: &mut BTreeMap<String, &'static str>,
) -> Result<()> {
    let mut first_missing = None;
    for id in required.filter(|id| !listed.contains_key(*id)) {
        states.insert(id.clone(), "unknown");
        first_missing.get_or_insert(id);
    }
    if let Some(id) = first_missing {
        return Err(format!("missing or conflicting archive state for {id}").into());
    }
    Ok(())
}

fn lineage<'a>(
    frozen: &'a BTreeMap<String, FrozenThread>,
    id: &'a str,
) -> impl Iterator<Item = &'a str> {
    std::iter::successors(Some(id), |current| {
        frozen[*current].parent_thread_id.as_deref()
    })
}
fn remaining(deadline: Instant) -> Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|time| !time.is_zero())
        .ok_or_else(|| "native archive exceeded its 30-second deadline".into())
}
fn final_text(turn: &mut TurnResult, item: &Value, fixed: bool) -> Result<()> {
    if item["type"] == "agentMessage"
        && (item["phase"].is_null() || item["phase"] == "final_answer")
        && item["delivery"] != "async"
    {
        let text = string(&item["text"])?;
        let mut end = text.len().min(FINAL_LIMIT);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let error = (text.len() > FINAL_LIMIT)
            .then(|| "native final output exceeds 64 KiB report limit; rawReport truncated".into());
        let id = native_id(&item["id"])?;
        if fixed || turn.report_id.as_deref() == Some(id) {
            ensure(
                turn.report_id.as_deref() == Some(id)
                    && turn.text == text[..end]
                    && turn.text_error == error,
                "conflicting native final report",
            )?;
        }
        turn.report_id = Some(id.into());
        turn.text = text[..end].into();
        turn.text_error = error;
    }
    Ok(())
}
pub fn outcome(turn: &TurnResult, review: bool) -> Value {
    let parsed = strict_json(turn.text.as_bytes());
    let (report, report_error) = match parsed {
        Ok(report) => {
            let error = if review {
                validate_review(&report)
            } else {
                validate_executor(&report)
            }
            .err()
            .map(|e| e.to_string());
            (report, error)
        }
        Err(error) => (Value::Null, Some(error.to_string())),
    };
    let report_error = turn.text_error.clone().or(report_error);
    let status = if turn.completed_at.is_some() {
        turn.status.as_str()
    } else {
        "unknown"
    };
    let result = if status != "completed" {
        match status {
            "failed" | "interrupted" if turn.error["codexErrorInfo"] == "sessionBudgetExceeded" => {
                "budget_exhausted"
            }
            "failed" | "interrupted"
                if turn.error["codexErrorInfo"] == "other"
                    && member(
                        &turn.error["message"],
                        &[
                            "request timed out",
                            "timeout waiting for child process to exit",
                        ],
                    ) =>
            {
                "timed_out"
            }
            "interrupted" => "cancelled",
            "failed" => "failed",
            _ => "unknown",
        }
    } else if !turn.error.is_null() || report_error.is_some() {
        "invalid_output"
    } else {
        report[if review { "verdict" } else { "status" }]
            .as_str()
            .unwrap()
    };
    json!({"outcome":result,"nativeStatus":status,"lastNativeStatus":turn.status,
        "rawReport":turn.text,"report":report,"reportError":report_error,"nativeError":native_error(&turn.error),
        "finalUsage":if status == "completed" && turn.error.is_null() { &turn.usage } else { &Value::Null }})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_results_require_terminal_valid_output() {
        let report = json!({"verdict":"APPROVE","summary":"checked","findings":[],"coverage":[{"check":"scope","status":"PASS","evidence":"read"}],"review_blockers":[],"deferred_acceptance":[]});
        let mut turn = TurnResult {
            status: "completed".into(),
            completed_at: Some(1),
            text: report.to_string(),
            usage: json!({"total":{"totalTokens":12}}),
            ..Default::default()
        };
        assert_eq!(outcome(&turn, true)["outcome"], "APPROVE");
        assert_eq!(outcome(&turn, true)["finalUsage"], turn.usage);
        for (status, expected) in [
            ("interrupted", "cancelled"),
            ("failed", "failed"),
            ("inProgress", "unknown"),
            ("unknown", "unknown"),
        ] {
            turn.status = status.into();
            let saved = outcome(&turn, true);
            assert_eq!(saved["outcome"], expected);
            assert_eq!(saved["report"], report);
            assert_eq!(saved["rawReport"], turn.text);
            assert!(saved["finalUsage"].is_null());
        }
        for (error, expected) in [
            (
                json!({"codexErrorInfo":"sessionBudgetExceeded","message":"budget reached"}),
                "budget_exhausted",
            ),
            (
                json!({"codexErrorInfo":"other","message":"request timed out"}),
                "timed_out",
            ),
            (
                json!({"codexErrorInfo":"other","message":"timeout waiting for child process to exit"}),
                "timed_out",
            ),
            (
                json!({"codexErrorInfo":"other","message":"unknown timeout-like error"}),
                "failed",
            ),
        ] {
            turn.status = "failed".into();
            turn.error = error;
            let saved = outcome(&turn, true);
            assert_eq!(saved["outcome"], expected);
            assert_eq!(saved["report"], report);
            assert_eq!(
                saved["nativeError"]["codexErrorInfo"],
                turn.error["codexErrorInfo"]
            );
            if expected != "timed_out" {
                assert!(saved["nativeError"].get("message").is_none());
            }
        }
        turn.status = "completed".into();
        assert_eq!(outcome(&turn, true)["outcome"], "invalid_output");
        turn.error = Value::Null;
        turn.completed_at = None;
        assert_eq!(outcome(&turn, true)["nativeStatus"], "unknown");
        assert_eq!(outcome(&turn, true)["report"], report);
        turn.completed_at = Some(1);
        turn.text = "no findings".into();
        assert_eq!(outcome(&turn, true)["outcome"], "invalid_output");
        assert!(outcome(&turn, true)["reportError"].is_string());
        turn.text = json!({"verdict":"APPROVE","summary":"incomplete"}).to_string();
        assert_eq!(outcome(&turn, true)["report"]["summary"], "incomplete");
        assert!(outcome(&turn, true)["reportError"].is_string());
        turn.text.clear();
        turn.status = "failed".into();
        assert_eq!(outcome(&turn, true)["outcome"], "failed");
        assert!(outcome(&turn, true)["report"].is_null());
    }
    #[test]
    fn report_limit_retains_a_bounded_utf8_diagnostic() {
        let mut turn = TurnResult::default();
        final_text(
            &mut turn,
            &json!({"id":"large","type":"agentMessage","text":"中".repeat(FINAL_LIMIT)}),
            false,
        )
        .unwrap();
        assert!(turn.text.len() <= FINAL_LIMIT);
        let saved = outcome(&turn, true);
        assert!(saved["reportError"].as_str().unwrap().contains("64 KiB"));
        assert_eq!(saved["rawReport"], turn.text);
        final_text(
            &mut turn,
            &json!({"id":"short","type":"agentMessage","text":"{}"}),
            false,
        )
        .unwrap();
        assert!(turn.text_error.is_none());
    }
}
