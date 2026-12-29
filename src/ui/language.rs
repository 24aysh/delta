//! Runs language servers for the open files and keeps them up to date.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::app::{App, Message};
use super::assist::{Ask, Link, PendingActions};
use super::document::{DocId, Document, Tab};
use super::hover::{Call, Hover};
use super::toasts::Severity as ToastSeverity;
use crate::core::python;
use crate::core::settings::ServerChoice;
use crate::lsp::servers::{self, Spec};
use crate::lsp::{Capabilities, Change, Client, Encoding, Event, Request, Severity};

/// Servers take minutes for larger files, and much memory.
const MAX_CHARS: usize = 5_000_000;
/// How long a server without open files stays, in case one is opened again.
const IDLE: Duration = Duration::from_secs(180);
/// A server that ends this often within [`CRASH_WINDOW`] is not started again.
const MAX_CRASHES: usize = 3;
const CRASH_WINDOW: Duration = Duration::from_secs(180);
/// How long saving waits for a file to be formatted.
const MAX_FORMAT: Duration = Duration::from_millis(1500);
/// How long a server may take to introduce itself. Some look through the whole project first.
const MAX_START: Duration = Duration::from_secs(120);
/// The least time between two rounds of questions that a server asks for.
const REFRESH: Duration = Duration::from_secs(1);
/// Pause in typing after which problems are asked for.
const SETTLED: Duration = Duration::from_millis(300);

enum State {
    Starting,
    Running(Client),
    Failed,
}

/// The folder of the extension that brings a server, and the command of the user.
type Choice = (Option<PathBuf>, Option<Vec<String>>);

struct Server {
    id: u64,
    spec: &'static Spec,
    choice: Choice,
    root: PathBuf,
    state: State,
    /// Path and language that each document was shown to the server with.
    opened: HashMap<DocId, (PathBuf, &'static str)>,
    /// Versions of the documents whose problems were asked for.
    pulled: HashMap<DocId, u64>,
    progress: Option<String>,
    idle_since: Option<Instant>,
    crashes: Vec<Instant>,
    /// When the program was started, or looked for.
    since: Instant,
    /// When the server last wanted that its problems are asked for again.
    refreshed: Option<Instant>,
    /// It wants that again, but has to wait for the end of the pause.
    wants_refresh: bool,
}

/// The servers of a document, found out once and again when the file changes its name or language.
struct Assigned {
    path: PathBuf,
    lang: &'static str,
    servers: Vec<u64>,
}

#[derive(Default)]
pub struct Languages {
    servers: Vec<Server>,
    assigned: HashMap<DocId, Assigned>,
    /// What has been asked, by server and token.
    pub(super) pending: HashMap<(u64, u64), Ask>,
    pub(super) hover: Option<Hover>,
    pub(super) call: Option<Call>,
    pub(super) link: Option<Link>,
    /// The document, version and word that was last asked about with Ctrl held.
    pub(super) link_asked: Option<(DocId, u64, std::ops::Range<usize>)>,
    pub(super) actions: Option<PendingActions>,
    /// Servers whose problems with starting were reported already.
    reported: HashSet<&'static str>,
}

impl Languages {
    /// Whether no server is or will be running.
    pub fn is_idle(&self) -> bool {
        self.servers
            .iter()
            .all(|s| matches!(s.state, State::Failed))
    }

    /// What the servers are doing, for the status bar.
    pub fn progress(&self) -> Option<String> {
        self.servers
            .iter()
            .find_map(|s| match (&s.state, &s.progress) {
                (State::Starting, _) => Some(format!("Starting {}...", s.spec.name)),
                (State::Running(client), _) if !client.is_ready() => {
                    Some(format!("Starting {}...", s.spec.name))
                }
                (State::Running(_), Some(text)) => Some(format!("{}: {text}", s.spec.name)),
                _ => None,
            })
    }

    pub(super) fn client(&mut self, server: u64) -> Option<&mut Client> {
        self.servers
            .iter_mut()
            .find(|s| s.id == server)
            .and_then(|s| match &mut s.state {
                State::Running(client) => Some(client),
                _ => None,
            })
    }

    pub(super) fn encoding(&mut self, server: u64) -> Encoding {
        self.client(server)
            .map(|c| c.encoding())
            .unwrap_or_default()
    }

    fn capabilities(
        &self,
        doc: DocId,
    ) -> impl Iterator<Item = (u64, std::sync::Arc<Capabilities>)> {
        let ids = self.assigned.get(&doc).map_or(&[][..], |a| &a.servers);
        let running = self.servers.iter().filter(move |s| ids.contains(&s.id));
        running.filter_map(|s| match &s.state {
            State::Running(client) if client.is_ready() => Some((s.id, client.capabilities())),
            _ => None,
        })
    }

    /// Servers of a document that can do something.
    pub(super) fn able(&self, doc: DocId, can: impl Fn(&Capabilities) -> bool) -> Vec<u64> {
        self.capabilities(doc)
            .filter(|(_, c)| can(c))
            .map(|(id, _)| id)
            .collect()
    }

    /// Chars that bring up suggestions, and those that bring up the parameters of a call.
    pub(super) fn triggers(&self, doc: DocId) -> (Vec<char>, Vec<char>) {
        let (mut suggest, mut call) = (Vec::new(), Vec::new());
        for (_, can) in self.capabilities(doc) {
            suggest.extend(can.triggers.iter());
            call.extend(can.signature_triggers.iter());
        }
        (suggest, call)
    }

    /// Asks a server something about a file. Returns whether an answer will come.
    pub(super) fn ask(&mut self, server: u64, path: &Path, request: Request, ask: Ask) -> bool {
        let token = self.client(server).and_then(|c| c.request(path, request));
        if let Some(token) = token {
            self.pending.insert((server, token), ask);
        }
        token.is_some()
    }

    /// Whether edits are for the text that a server was told last.
    pub(super) fn are_current(&mut self, server: u64, changes: &[Change]) -> bool {
        self.client(server).is_some_and(|client| {
            changes.iter().all(|change| match change {
                Change::Edit {
                    path,
                    version: Some(version),
                    ..
                } => client.is_current(path, *version),
                _ => true,
            })
        })
    }

    /// Takes back questions whose answers nobody needs anymore.
    pub(super) fn cancel(&mut self, unneeded: impl Fn(&Ask) -> bool) {
        let gone: Vec<(u64, u64)> = self
            .pending
            .iter()
            .filter(|(_, ask)| unneeded(ask))
            .map(|(key, _)| *key)
            .collect();
        for (server, token) in gone {
            self.pending.remove(&(server, token));
            if let Some(client) = self.client(server) {
                client.cancel(token);
            }
        }
    }

    pub fn saved(&mut self, path: &Path, doc: &Document) {
        for server in &mut self.servers {
            if let State::Running(client) = &mut server.state {
                client.saved(path, &doc.buffer);
            }
        }
    }

    pub fn files_changed(&mut self, paths: &[PathBuf]) {
        for server in &mut self.servers {
            if let State::Running(client) = &mut server.state {
                client.files_changed(paths);
            }
        }
    }
}

impl App {
    /// Whether a server should run, with its extension's folder and the command to use.
    fn server_choice(&self, spec: &Spec) -> Option<Choice> {
        let extension = self.server_extension(spec);
        match self.settings.language_servers.get(spec.id) {
            Some(ServerChoice::Off) => None,
            Some(ServerChoice::On) => Some((extension, None)),
            Some(ServerChoice::Command(command)) => Some((extension, Some(command.clone()))),
            None => extension.map(|dir| (Some(dir), None)),
        }
    }

    /// Stops all servers and starts those that are needed again.
    pub(super) fn restart_servers(&mut self) {
        self.stop_servers(|_| true);
        self.languages.reported.clear();
    }

    /// Called when extensions or settings changed: some servers may have to go, others to come.
    pub(super) fn review_servers(&mut self) {
        let unwanted: Vec<u64> = self
            .languages
            .servers
            .iter()
            .filter(|s| {
                self.server_choice(s.spec).as_ref() != Some(&s.choice)
                    || matches!(s.state, State::Failed)
            })
            .map(|s| s.id)
            .collect();
        self.stop_servers(|id| unwanted.contains(&id));
        self.languages.reported.clear();
    }

    pub(super) fn stop_servers_with(&mut self, which: impl Fn(&Spec) -> bool) {
        let servers = self.languages.servers.iter();
        let ids: Vec<u64> = servers.filter(|s| which(s.spec)).map(|s| s.id).collect();
        self.stop_servers(|id| ids.contains(&id));
    }

    pub(super) fn stop_servers(&mut self, which: impl Fn(u64) -> bool) {
        // Dropping a client ends its server in the background.
        let gone: Vec<Server> = self
            .languages
            .servers
            .extract_if(.., |s| which(s.id))
            .collect();
        for server in &gone {
            self.problems.forget(server.id);
        }
        let lost = |(server, _): &(u64, u64), _: &mut Ask| gone.iter().any(|g| g.id == *server);
        for (_, ask) in self.languages.pending.extract_if(lost).collect::<Vec<_>>() {
            if let Ask::Format {
                doc, save: Some(_), ..
            } = ask
            {
                self.save_doc(doc, false);
            }
        }
        let languages = &mut self.languages;
        languages.assigned.clear();
        (languages.hover, languages.call, languages.link) = (None, None, None);
        languages.link_asked = None;
    }

    /// Finds the servers for the visible documents and tells all of them what has changed.
    pub(super) fn update_servers(&mut self) {
        self.save_without_answer();
        let visible: Vec<DocId> = self
            .groups
            .iter()
            .filter_map(|g| g.active_tab().and_then(Tab::doc))
            .collect();
        for id in visible {
            self.assign_servers(id);
        }
        let docs = &self.docs;
        self.languages
            .assigned
            .retain(|id, _| docs.contains_key(id));
        let Self {
            languages,
            docs,
            ctx,
            problems,
            ..
        } = self;
        let mut idle = Vec::new();
        for server in &mut languages.servers {
            let State::Running(client) = &mut server.state else {
                continue;
            };
            let assigned = &languages.assigned;
            let belongs = |id: &DocId, path: &Path, lang: &str| {
                assigned.get(id).is_some_and(|a| {
                    a.path == path && a.lang == lang && a.servers.contains(&server.id)
                })
            };
            let pulled = &mut server.pulled;
            server.opened.retain(|id, (path, lang)| {
                let stays = belongs(id, path, lang);
                if !stays {
                    client.close(path);
                    if pulled.remove(id).is_some() {
                        // Nobody would ever correct them.
                        problems.set(
                            server.id,
                            Encoding::default(),
                            path.clone(),
                            Vec::new(),
                            None,
                        );
                    }
                }
                stays
            });
            for (id, a) in assigned
                .iter()
                .filter(|(_, a)| a.servers.contains(&server.id))
            {
                let Some(doc) = docs.get(id) else { continue };
                if server.opened.contains_key(id) {
                    client.sync(&a.path, &doc.buffer);
                } else {
                    client.open(&a.path, a.lang, &doc.buffer);
                    server.opened.insert(*id, (a.path.clone(), a.lang));
                }
            }
            if server.opened.is_empty() {
                let since = *server.idle_since.get_or_insert_with(Instant::now);
                match IDLE.checked_sub(since.elapsed()) {
                    Some(rest) => ctx.request_repaint_after(rest),
                    None => idle.push(server.id),
                }
            } else {
                server.idle_since = None;
            }
        }
        if !idle.is_empty() {
            self.stop_servers(|id| idle.contains(&id));
        }
        self.give_up_starting();
        self.pull_problems();
    }

    /// Ends servers that never answer the first message.
    fn give_up_starting(&mut self) {
        let mut late = Vec::new();
        for server in &self.languages.servers {
            if matches!(&server.state, State::Running(client) if !client.is_ready()) {
                match MAX_START.checked_sub(server.since.elapsed()) {
                    Some(rest) => self.ctx.request_repaint_after(rest),
                    None => late.push((server.id, server.spec.name)),
                }
            }
        }
        for (id, name) in late {
            self.forget_questions(id);
            if let Some(server) = self.languages.servers.iter_mut().find(|s| s.id == id) {
                // Dropping the client ends its server in the background.
                server.state = State::Failed;
                server.opened.clear();
            }
            self.error(format!(
                "{name} did not answer within two minutes and was stopped. \"Language Servers: \
                 Restart\" starts it again."
            ));
        }
    }

    /// Saves files whose server takes too long to format them.
    fn save_without_answer(&mut self) {
        let mut late = Vec::new();
        for (key, ask) in &self.languages.pending {
            if let Ask::Format {
                doc,
                save: Some(since),
                ..
            } = ask
            {
                match MAX_FORMAT.checked_sub(since.elapsed()) {
                    Some(rest) => self.ctx.request_repaint_after(rest),
                    None => late.push((*key, *doc)),
                }
            }
        }
        for ((server, token), doc) in late {
            self.languages.pending.remove(&(server, token));
            if let Some(client) = self.languages.client(server) {
                client.cancel(token);
            }
            self.save_doc(doc, false);
            self.note("Saved without formatting, as the language server did not answer in time.");
        }
    }

    /// Asks for the problems of documents from servers that do not report them by themselves.
    fn pull_problems(&mut self) {
        let mut questions = Vec::new();
        for server in self
            .languages
            .servers
            .iter_mut()
            .filter(|s| s.wants_refresh)
        {
            let since = server.refreshed.map(|at| at.elapsed());
            match since.and_then(|since| REFRESH.checked_sub(since)) {
                Some(rest) => self.ctx.request_repaint_after(rest),
                None => {
                    server.pulled.clear();
                    (server.refreshed, server.wants_refresh) = (Some(Instant::now()), false);
                }
            }
        }
        for server in &self.languages.servers {
            let State::Running(client) = &server.state else {
                continue;
            };
            if !client.is_ready() || !client.capabilities().pull_diagnostics {
                continue;
            }
            for (id, (path, _)) in &server.opened {
                let Some(doc) = self.docs.get(id) else {
                    continue;
                };
                let version = doc.buffer.version();
                if server.pulled.get(id) == Some(&version) {
                    continue;
                }
                let wait = doc.edited_at.and_then(|t| SETTLED.checked_sub(t.elapsed()));
                match wait {
                    Some(wait) => self.ctx.request_repaint_after(wait),
                    None => questions.push((server.id, *id, version, path.clone())),
                }
            }
        }
        for (server, doc, version, path) in questions {
            self.languages
                .cancel(|ask| matches!(ask, Ask::Problems { server: s, doc: d, .. } if (*s, *d) == (server, doc)));
            self.languages.ask(
                server,
                &path,
                Request::Diagnostics,
                Ask::Problems {
                    server,
                    doc,
                    path: path.clone(),
                },
            );
            if let Some(server) = self.languages.servers.iter_mut().find(|s| s.id == server) {
                server.pulled.insert(doc, version);
            }
        }
    }

    fn assign_servers(&mut self, id: DocId) {
        let Some(doc) = self.docs.get(&id) else {
            return;
        };
        let Some(path) = doc
            .path
            .as_ref()
            .filter(|_| !doc.binary && doc.buffer.len_chars() < MAX_CHARS)
        else {
            self.languages.assigned.remove(&id);
            return;
        };
        let known = self.languages.assigned.get(&id);
        if known.is_some_and(|a| a.path == *path && a.lang == doc.lang.id) {
            return;
        }
        let (path, lang) = (path.clone(), doc.lang.id);
        let mut found = Vec::new();
        for spec in servers::for_language(lang) {
            let Some(choice) = self.server_choice(spec) else {
                continue;
            };
            let root = servers::root(spec, &path, self.root.as_deref());
            let running = self
                .languages
                .servers
                .iter()
                .find(|s| s.spec.id == spec.id && s.root == root);
            if let Some(server) = running {
                found.push(server.id);
                continue;
            }
            let server = self.new_id();
            self.languages.servers.push(Server {
                id: server,
                spec,
                choice: choice.clone(),
                root: root.clone(),
                state: State::Starting,
                opened: HashMap::new(),
                pulled: HashMap::new(),
                progress: None,
                idle_since: None,
                crashes: Vec::new(),
                since: Instant::now(),
                refreshed: None,
                wants_refresh: false,
            });
            self.start_server(server, spec, root, choice);
            found.push(server);
        }
        self.languages.assigned.insert(
            id,
            Assigned {
                path,
                lang,
                servers: found,
            },
        );
    }

    /// Looking for the program and starting it can take a moment, so that happens on a thread.
    fn start_server(
        &self,
        server: u64,
        spec: &'static Spec,
        root: PathBuf,
        (extension, command): Choice,
    ) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let chosen = spec.uses_python.then(|| self.chosen_interpreter());
        let workspace = self.root.clone();
        self.spawn(move || {
            let emit = move |event| {
                // Nobody listens anymore once the window is closing.
                drop(tx.send(Message::Server(server, event)));
                ctx.request_repaint();
            };
            let client = servers::launch(spec, extension.as_deref(), command.as_deref()).and_then(
                |mut launch| {
                    let near = || python::near(&root, workspace.as_deref());
                    if let Some(python) = chosen.and_then(|chosen| chosen.or_else(near)) {
                        servers::use_python(&mut launch, &python);
                    }
                    Client::start(launch, Some(&root), emit).map_err(|e| format!("{e:#}"))
                },
            );
            Some(Message::ServerStarted(server, client.map(Box::new)))
        });
    }

    pub(super) fn server_started(&mut self, id: u64, result: Result<Box<Client>, String>) {
        let Some(server) = self.languages.servers.iter_mut().find(|s| s.id == id) else {
            return;
        };
        let spec = server.spec;
        match result {
            Ok(client) => {
                server.state = State::Running(*client);
                server.since = Instant::now();
                self.log(spec.name, "Started");
            }
            Err(problem) => {
                server.state = State::Failed;
                if self.languages.reported.insert(spec.id) {
                    self.error(problem);
                }
            }
        }
    }

    /// Handles what a server reports.
    pub(super) fn server_event(&mut self, id: u64, event: Event) {
        let Some(server) = self.languages.servers.iter_mut().find(|s| s.id == id) else {
            return;
        };
        let name = server.spec.name;
        match event {
            Event::Ready => self.log(name, "Ready"),
            Event::Progress(text) => server.progress = text,
            Event::RefreshDiagnostics => server.wants_refresh = true,
            Event::Diagnostics { path, items } => {
                let encoding = self.languages.encoding(id);
                let doc = self.docs.values().find(|d| d.path.as_ref() == Some(&path));
                self.problems.set(id, encoding, path, items, doc);
            }
            Event::Reply { token, reply } => {
                if let Some(ask) = self.languages.pending.remove(&(id, token)) {
                    self.answered(id, ask, reply);
                }
            }
            Event::ApplyEdit { token, changes } => {
                let done = self.apply_from_server(id, changes);
                if let Some(client) = self.languages.client(id) {
                    client.applied(token, done);
                }
            }
            Event::Message(severity, text) => {
                self.log(name, &text);
                match severity {
                    Severity::Error => self
                        .toasts
                        .push(ToastSeverity::Error, format!("{name}: {text}")),
                    Severity::Warning => self
                        .toasts
                        .push(ToastSeverity::Info, format!("{name}: {text}")),
                    Severity::Info | Severity::Hint => {}
                }
            }
            Event::Log(text) => self.log(name, &text),
            Event::Exited(text) => self.server_ended(id, &text),
        }
    }

    fn server_ended(&mut self, id: u64, text: &str) {
        self.problems.forget(id);
        self.forget_questions(id);
        let Some(server) = self.languages.servers.iter_mut().find(|s| s.id == id) else {
            return;
        };
        let (spec, root) = (server.spec, server.root.clone());
        server.opened.clear();
        server.pulled.clear();
        server.progress = None;
        server.crashes.retain(|t| t.elapsed() < CRASH_WINDOW);
        server.crashes.push(Instant::now());
        let again = server.crashes.len() < MAX_CRASHES;
        server.state = if again {
            State::Starting
        } else {
            State::Failed
        };
        self.log(spec.name, text);
        match self.server_choice(spec).filter(|_| again) {
            Some(choice) => self.start_server(id, spec, root, choice),
            None => self.error(format!(
                "{} stopped working. \"Language Servers: Restart\" starts it again. {text}",
                spec.name
            )),
        }
    }

    /// Goes on without the answers of a server that will not give any.
    fn forget_questions(&mut self, id: u64) {
        let lost: Vec<(u64, u64)> = self
            .languages
            .pending
            .keys()
            .filter(|k| k.0 == id)
            .copied()
            .collect();
        for key in lost {
            if let Some(ask) = self.languages.pending.remove(&key) {
                self.answered(id, ask, Err(String::new()));
            }
        }
    }
}
