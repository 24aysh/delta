//! Installing, updating and removing extensions.

use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail, ensure};

use super::app::{App, Focus, Message};
use super::dialog::{Content, Dialog};
use super::extensions::Event;
use super::marketplace::Verdict;
use crate::core::extension::{self, Installed, Manifest, Support};
use crate::core::registry::{self, Details};
use crate::core::settings::{DARK, LIGHT};
use crate::lsp::servers::{self, Spec};

/// Extensions that are looked at when one brings others along.
const MAX_EXTRAS: usize = 24;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether Delta can start the language server of this extension.
pub fn known_server(id: &str) -> bool {
    servers::for_extension(&id.to_lowercase()).is_some()
}

/// Whether an extension lacks the server that is downloaded separately.
pub fn is_incomplete(extension: &Installed) -> bool {
    servers::for_extension(&extension.manifest.id.to_lowercase())
        .is_some_and(|spec| spec.npm_package().is_some() && !extension.dir.join("server").is_dir())
}

/// An installation that is running. It is off the list as soon as it is canceled, and what still
/// arrives of it is ignored.
#[derive(Default)]
pub struct Job {
    pub name: String,
    /// What to say while nothing is downloaded.
    pub label: &'static str,
    /// In thousandths.
    done: AtomicU32,
    cancel: AtomicBool,
}

impl Job {
    /// The part that is done, once that is known.
    pub fn done(&self) -> Option<f32> {
        match self.done.load(Ordering::Relaxed) {
            0 => None,
            n => Some(n as f32 / 1000.0),
        }
    }

    fn is_canceled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Reports the downloads of a job as parts of the whole.
struct Steps<'a> {
    job: &'a Job,
    at: u32,
    count: u32,
}

impl Steps<'_> {
    fn report(&self, bytes: u64, total: Option<u64>) {
        let part = total
            .filter(|t| *t > 0)
            .map_or(0.0, |t| bytes as f64 / t as f64);
        let done = (f64::from(self.at) + part.min(1.0)) / f64::from(self.count);
        self.job
            .done
            .store((done * 1000.0) as u32, Ordering::Relaxed);
    }
}

/// What is about to be installed.
#[derive(Debug)]
pub struct Plan {
    main: Details,
    /// Extensions that it needs or brings along, as far as Delta can use them.
    extras: Vec<Manifest>,
    /// It only installs other extensions, and none of them works.
    is_empty_pack: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Unsupported,
    Extras,
    Trust,
}

/// An installation or an update with what is known and decided about it so far.
#[derive(Clone, Debug)]
pub struct Question {
    id: String,
    name: String,
    /// The version that is replaced.
    old: Option<String>,
    /// Missing until Open VSX has told more.
    plan: Option<Arc<Plan>>,
    /// What to ask next.
    step: Step,
    is_warned: bool,
    with_extras: Option<bool>,
}

fn publisher_of(id: &str) -> String {
    id.split('.').next().unwrap_or_default().to_lowercase()
}

impl Plan {
    /// Reads about an extension and those that come with it. Runs on a worker thread.
    fn prepare(
        id: &str,
        installed: &HashSet<String>,
        old: Option<&str>,
        job: &Job,
    ) -> Result<Option<Self>> {
        let main = registry::details(id)?;
        if old.is_some_and(|old| !is_newer(&main.manifest.version, old)) {
            return Ok(None);
        }
        let mut extras: Vec<Manifest> = Vec::new();
        let mut is_empty_pack = Verdict::new(&main.manifest).support == Support::Pack;
        if old.is_none() {
            let others = main.manifest.needs.iter().chain(&main.manifest.pack);
            for other in others.take(MAX_EXTRAS) {
                ensure!(!job.is_canceled(), "The installation was canceled");
                if installed.contains(&other.to_lowercase()) {
                    is_empty_pack = false;
                    continue;
                }
                if extras.iter().any(|e| e.id.eq_ignore_ascii_case(other)) {
                    continue;
                }
                // Extensions of Microsoft are often missing on Open VSX, and would not work anyway.
                if let Ok(manifest) = registry::manifest(other)
                    && manifest.support(known_server(&manifest.id)) != Support::None
                {
                    extras.push(manifest);
                }
            }
        }
        is_empty_pack &= extras.is_empty() && old.is_none();
        Ok(Some(Self {
            main,
            extras,
            is_empty_pack,
        }))
    }
}

impl Question {
    /// The extensions to install besides the one that was asked for.
    fn extras(&self) -> &[Manifest] {
        match &self.plan {
            Some(plan) if self.with_extras == Some(true) => &plan.extras,
            _ => &[],
        }
    }

    /// Publishers whose programs would run on this computer.
    fn publishers(&self) -> Vec<String> {
        let mut publishers = Vec::new();
        for id in self.extras().iter().map(|e| &e.id).chain([&self.id]) {
            let publisher = publisher_of(id);
            if known_server(id) && !publishers.contains(&publisher) {
                publishers.push(publisher);
            }
        }
        publishers
    }
}

/// Compares versions such as "1.10.2" by their numbers.
fn is_newer(version: &str, than: &str) -> bool {
    let numbers = |version: &str| -> Vec<u64> {
        let version = version.split(['-', '+']).next().unwrap_or_default();
        version
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    numbers(version) > numbers(than)
}

/// Downloads and unpacks one extension, with its language server if that comes separately.
fn fetch(details: &Details, dir: &Path, steps: &mut Steps<'_>) -> Result<Installed> {
    let job = steps.job;
    ensure!(!job.is_canceled(), "The installation was canceled");
    let id = &details.manifest.id;
    let report = |bytes, total| steps.report(bytes, total);
    let package = registry::download(details, &report, &job.cancel)?;
    steps.at += 1;
    let installed = extension::unpack(&package, dir, |manifest, folder| {
        let is_right = manifest.id.eq_ignore_ascii_case(id);
        ensure!(is_right, "The package contains another extension");
        if let Some(npm) = servers::for_extension(&id.to_lowercase()).and_then(Spec::npm_package) {
            let report = |bytes, total| steps.report(bytes, total);
            registry::npm(&npm, &folder.join("server"), &report, &job.cancel)?;
            steps.at += 1;
        }
        ensure!(!job.is_canceled(), "The installation was canceled");
        Ok(())
    })?;
    Ok(installed)
}

/// Turns a panic into an error. The job would stay on the list forever otherwise.
fn guarded<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    let result = catch_unwind(AssertUnwindSafe(work));
    result.unwrap_or_else(|_| bail!("Delta cannot read this extension"))
}

fn downloads(id: &str) -> u32 {
    let has_package =
        servers::for_extension(&id.to_lowercase()).is_some_and(|s| s.npm_package().is_some());
    1 + u32::from(has_package)
}

fn seconds_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl App {
    /// First step of an installation or an update.
    pub(super) fn install(&mut self, id: &str) {
        if self.extensions.job(id).is_some() {
            return;
        }
        let installed = self.extensions.store().get(id);
        let old = installed.filter(|e| !is_incomplete(e));
        self.ask(Question {
            id: id.to_owned(),
            name: self.extension_name(id),
            old: old.map(|e| e.manifest.version.clone()),
            plan: None,
            step: Step::Unsupported,
            is_warned: false,
            with_extras: None,
        });
    }

    /// Puts a new job on the list.
    fn add_job(&mut self, id: &str, name: &str, label: &'static str) -> Arc<Job> {
        let job = Arc::new(Job {
            name: name.to_owned(),
            label,
            ..Job::default()
        });
        self.extensions.jobs.push((id.to_owned(), Arc::clone(&job)));
        job
    }

    /// Takes a job off the list. Returns whether it was there, and so was not canceled.
    fn end_job(&mut self, job: &Arc<Job>) -> bool {
        let before = self.extensions.jobs.len();
        self.extensions
            .jobs
            .retain(|(_, known)| !Arc::ptr_eq(known, job));
        self.extensions.jobs.len() < before
    }

    /// Finds out what an installation consists of.
    fn prepare(&mut self, question: Question) {
        let job = self.add_job(&question.id, &question.name, "Preparing...");
        let all = self.extensions.store().all().iter();
        let installed = all.map(|e| e.manifest.id.to_lowercase()).collect();
        self.spawn(move || {
            let old = question.old.as_deref();
            let plan = guarded(|| Plan::prepare(&question.id, &installed, old, &job));
            Some(Message::Extension(Box::new(Event::Prepared {
                question,
                job,
                result: plan.map(|plan| plan.map(Arc::new)),
            })))
        });
    }

    pub(super) fn cancel_install(&mut self, id: &str) {
        if let Some(job) = self.extensions.job(id).cloned() {
            job.cancel.store(true, Ordering::Relaxed);
            self.end_job(&job);
        }
    }

    pub(super) fn update_all_extensions(&mut self) {
        let ids: Vec<String> = self.updates().map(|(id, _)| id.to_owned()).collect();
        if ids.is_empty() {
            self.notify("All extensions are up to date.");
        }
        for id in ids {
            self.install(&id);
        }
    }

    pub(super) fn prepared(
        &mut self,
        question: Question,
        job: &Arc<Job>,
        result: Result<Option<Arc<Plan>>>,
    ) {
        if !self.end_job(job) {
            return;
        }
        let id = &question.id;
        match result {
            Ok(Some(plan)) => self.ask(Question {
                name: plan.main.manifest.name.clone(),
                plan: Some(plan),
                ..question
            }),
            Ok(None) => {
                self.forget_update(id);
                self.notify(format!("{} is up to date.", question.name));
            }
            Err(e) => self.error(format!("{id} could not be installed: {e:#}")),
        }
    }

    /// Asks the next question that needs an answer, or goes on. What is known already is asked right
    /// after the click, as nobody expects a question later.
    fn ask(&mut self, mut question: Question) {
        question.step = if self.is_useless(&question) && !question.is_warned {
            Step::Unsupported
        } else if question.with_extras.is_none()
            && question.plan.as_ref().is_some_and(|p| !p.extras.is_empty())
        {
            Step::Extras
        } else if !self.untrusted(&question).is_empty() {
            Step::Trust
        } else if let Some(plan) = question.plan.clone() {
            return self.start(&question, plan);
        } else {
            return self.prepare(question);
        };
        self.extensions
            .questions
            .push_back(Dialog::Extension(question));
    }

    /// Whether a new extension is known to do nothing.
    fn is_useless(&self, question: &Question) -> bool {
        let support = match &question.plan {
            Some(plan) if plan.is_empty_pack => Some(Support::None),
            Some(plan) => Some(Verdict::new(&plan.main.manifest).support),
            None => self.known_support(&question.id),
        };
        question.old.is_none() && support == Some(Support::None)
    }

    fn untrusted(&self, question: &Question) -> Vec<String> {
        let mut publishers = question.publishers();
        publishers.retain(|p| !self.state.trusted_publishers.contains(p));
        publishers
    }

    pub(super) fn question_content(&self, question: &Question) -> Content {
        let name = &question.name;
        let plan = question.plan.as_ref();
        match question.step {
            Step::Unsupported => Content {
                title: format!("'{name}' does not work in Delta."),
                detail: if plan.is_some_and(|p| p.is_empty_pack) {
                    "It only installs other extensions, and none of them works in Delta."
                } else {
                    "It consists of program code for Visual Studio Code, which Delta does not \
                     run. Once installed, it will do nothing."
                }
                .into(),
                buttons: vec!["Install Anyway", "Cancel"],
            },
            Step::Extras => {
                let list: Vec<String> = plan
                    .iter()
                    .flat_map(|plan| &plan.extras)
                    .map(|e| {
                        format!(
                            "{} ({})",
                            e.name,
                            e.features(known_server(&e.id)).join(", ")
                        )
                    })
                    .collect();
                Content {
                    title: format!("'{name}' comes with other extensions. Install them too?"),
                    detail: format!("These work in Delta:\n\n{}", list.join("\n")),
                    buttons: vec!["Install All", "Only This One", "Cancel"],
                }
            }
            Step::Trust => {
                let publishers = self.untrusted(question);
                let quoted: Vec<String> = publishers.iter().map(|p| format!("\"{p}\"")).collect();
                let plural = if publishers.len() == 1 { "" } else { "s" };
                Content {
                    title: format!("Do you trust the publisher{plural} {}?", quoted.join(", ")),
                    detail: format!(
                        "'{name}' brings a program that will run on this computer and can do \
                         everything that you can do. Delta cannot check what it does. Only \
                         continue if you trust the publisher{plural}."
                    ),
                    buttons: vec!["Trust & Install", "Cancel"],
                }
            }
        }
    }

    pub(super) fn answer_question(&mut self, mut question: Question, button: usize) {
        match question.step {
            Step::Unsupported => question.is_warned = true,
            Step::Extras => question.with_extras = Some(button == 0),
            Step::Trust => {
                let publishers = self.untrusted(&question);
                self.state.trusted_publishers.extend(publishers);
                self.save_state();
            }
        }
        self.ask(question);
    }

    /// Downloads and unpacks everything, the extension itself last, on a worker thread.
    fn start(&mut self, question: &Question, plan: Arc<Plan>) {
        let main = plan.main.manifest.id.clone();
        if self.extensions.job(&main).is_some() {
            return;
        }
        let job = self.add_job(&main, &question.name, "Installing");
        let extras = question.extras().to_vec();
        let dir = self.extensions.dir().to_path_buf();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.spawn(move || {
            let ids = extras.iter().map(|e| &e.id).chain([&main]);
            let count = ids.map(|id| downloads(id)).sum();
            let mut steps = Steps {
                job: &job,
                at: 0,
                count,
            };
            let event = |id: &str, result, is_main| {
                Message::Extension(Box::new(Event::Installed {
                    id: id.to_owned(),
                    job: Arc::clone(&job),
                    result,
                    is_main,
                }))
            };
            for extra in &extras {
                if job.is_canceled() {
                    break;
                }
                let details = registry::details(&extra.id);
                let result =
                    details.and_then(|details| guarded(|| fetch(&details, &dir, &mut steps)));
                // Nobody listens anymore once the window is closing.
                drop(tx.send(event(&extra.id, result, false)));
                ctx.request_repaint();
            }
            let result = guarded(|| fetch(&plan.main, &dir, &mut steps));
            Some(event(&main, result, true))
        });
    }

    pub(super) fn installed(
        &mut self,
        id: &str,
        job: &Arc<Job>,
        result: Result<Installed>,
        is_main: bool,
    ) {
        if is_main {
            self.end_job(job);
        }
        let installed = match result {
            Ok(installed) if is_main && job.is_canceled() => {
                // It was unpacked just before. The same version may have been there already.
                let known = self.extensions.store().get(id);
                if known.is_none_or(|known| known.dir != installed.dir) {
                    extension::discard_later(installed.dir);
                }
                return;
            }
            Ok(installed) => installed,
            Err(_) if job.is_canceled() => return,
            Err(e) => return self.error(format!("{id} could not be installed: {e:#}")),
        };
        let is_new = self.extensions.store().get(id).is_none();
        // The folder of the version before goes away.
        self.release(id);
        let added = self
            .extensions
            .store_mut()
            .map_or(Ok(()), |s| s.add(installed.clone()));
        if let Err(e) = added {
            // It is there, but the next start has to find that out by itself.
            self.error(format!("{e:#}"));
        }
        let manifest = &installed.manifest;
        self.log(
            "extensions",
            &format!("Installed {} {}", manifest.id, manifest.version),
        );
        self.forget_update(id);
        self.set_verdict(&manifest.id, Verdict::of_installed(&installed));
        self.extensions_changed();
        if is_main && is_new {
            self.offer(manifest);
        }
    }

    /// Lets the user choose one of the new themes at once, or tells what is there now.
    fn offer(&mut self, manifest: &Manifest) {
        let is_free = self.quick.is_none() && self.dialog.is_none() && self.menu.is_none();
        // A list that opens by itself must not catch the keys of somebody who went on typing.
        let is_waiting = self.shows_extension(&manifest.id) || self.focus == Focus::Extensions;
        if is_free && is_waiting && !manifest.themes.is_empty() {
            return self.pick_theme(Some(&manifest.id));
        }
        if is_free && is_waiting && !manifest.icon_themes.is_empty() {
            return self.pick_icon_theme(Some(&manifest.id));
        }
        let verdict = Verdict::new(manifest);
        self.notify(match verdict.support {
            // Those of its extensions that were installed too are in the list.
            Support::None | Support::Pack => format!("{} is installed.", manifest.name),
            _ => format!("{} is installed. {}.", manifest.name, verdict.text),
        });
    }

    pub(super) fn uninstall(&mut self, id: &str) {
        let extension = self.extensions.store().get(id);
        if let Some(manifest) = extension.map(|e| e.manifest.clone()) {
            self.set_verdict(&manifest.id, Verdict::new(&manifest));
        }
        self.release(id);
        self.forget_update(id);
        let Some(dir) = self.extensions.store().get(id).map(|e| e.dir.clone()) else {
            return;
        };
        // On Windows this waits until the programs of the extension have ended.
        let id = id.to_owned();
        self.spawn(move || {
            let result = extension::discard(&dir);
            Some(Message::Extension(Box::new(Event::Removed { id, result })))
        });
    }

    pub(super) fn removed(&mut self, id: &str, result: std::io::Result<()>) {
        match result {
            Ok(()) => self.change_store(|store| store.remove(id)),
            Err(e) => self.error(format!(
                "{id} could not be removed: {e}. Close the programs that use it and try again."
            )),
        }
    }

    /// Takes in what another window has installed or removed.
    pub(super) fn check_extensions(&mut self) {
        if self.extensions.is_outdated() {
            self.extensions.reopen();
            self.extensions_changed();
        }
    }

    /// Stops the servers of an extension whose folder is about to go away. Windows does not delete
    /// programs that are running.
    fn release(&mut self, id: &str) {
        if cfg!(windows) {
            let id = id.to_lowercase();
            self.stop_servers_with(|spec| spec.extensions.contains(&id.as_str()));
        }
    }

    pub(super) fn enable_extension(&mut self, id: &str, enabled: bool) {
        self.change_store(|store| store.set_enabled(id, enabled));
    }

    fn change_store(&mut self, change: impl FnOnce(&mut extension::Store) -> Result<()>) {
        if let Some(Err(e)) = self.extensions.store_mut().map(change) {
            self.error(format!("{e:#}"));
        }
        self.extensions_changed();
    }

    /// Called whenever an extension was installed, updated, removed, enabled or disabled.
    pub(super) fn extensions_changed(&mut self) {
        self.snippets.forget();
        self.review_servers();
        self.refresh_color_theme();
        self.refresh_icon_theme();
    }

    /// Follows the setting after the file of the color theme moved, went away or came back.
    fn refresh_color_theme(&mut self) {
        let name = self.wanted_theme();
        let before = self.extensions.theme_file.clone();
        if let Some(choice) = self.find_theme(&name) {
            if choice.file().map(Path::to_path_buf) != before {
                self.set_theme(&name);
            }
            return;
        }
        if before.is_none() {
            return;
        }
        // The settings are changed too, or every start would complain.
        let default = if self.theme.dark { DARK } else { LIGHT };
        let mut themes = [
            (
                "workbench.preferredDarkColorTheme",
                self.settings.dark_theme.clone(),
                DARK,
            ),
            (
                "workbench.preferredLightColorTheme",
                self.settings.light_theme.clone(),
                LIGHT,
            ),
            (
                "workbench.colorTheme",
                self.settings.color_theme.clone(),
                default,
            ),
        ];
        // Each change takes effect at once, so the theme in use has to come first.
        themes.sort_by_key(|(key, ..)| {
            (*key == "workbench.colorTheme") == self.settings.detect_color_scheme
        });
        for (key, value, default) in themes {
            if self.find_theme(&value).is_none() {
                self.set_setting(key, default.into());
            }
        }
        self.apply_theme();
        let now = &self.theme.name;
        self.notify(format!(
            "The color theme \"{name}\" is gone, so {now} takes its place."
        ));
    }

    // ----- updates ------------------------------------------------------------------------------

    /// Installed extensions with a newer version, as id and version.
    fn updates(&self) -> impl Iterator<Item = (&str, &str)> {
        self.state
            .extension_updates
            .iter()
            .filter_map(|(id, version)| {
                let installed = self.extensions.store().get(id)?;
                is_newer(version, &installed.manifest.version)
                    .then_some((id.as_str(), version.as_str()))
            })
    }

    pub(super) fn count_updates(&self) -> usize {
        self.updates().count()
    }

    pub(super) fn newer_version(&self, id: &str) -> Option<&str> {
        self.updates()
            .find(|(known, _)| known.eq_ignore_ascii_case(id))
            .map(|(_, version)| version)
    }

    fn forget_update(&mut self, id: &str) {
        if self
            .state
            .extension_updates
            .remove(&id.to_lowercase())
            .is_some()
        {
            self.save_state();
        }
    }

    /// Looks for newer versions, by itself at most once a day.
    pub(super) fn check_for_updates(&mut self, asked_for: bool) {
        let all = self.extensions.store().all();
        let ids: Vec<String> = all.iter().map(|e| e.manifest.id.clone()).collect();
        if ids.is_empty() {
            if asked_for {
                self.notify("There are no extensions to update.");
            }
            return;
        }
        let age = seconds_now().saturating_sub(self.state.extensions_checked);
        if !asked_for && (self.extensions.checked_for_updates || age < DAY.as_secs()) {
            return;
        }
        // Without a connection, opening the view again does not try again.
        self.extensions.checked_for_updates = true;
        self.spawn(move || {
            let mut found = Vec::new();
            let mut problem = None;
            for id in ids {
                match registry::listing(&id) {
                    Ok(listing) => found.push((id.to_lowercase(), listing.map(|l| l.version))),
                    Err(e) => problem = Some(e),
                }
            }
            // One that fails must not hide the others. Without any answer, there is no connection.
            let result = match problem {
                Some(e) if found.is_empty() => Err(e),
                _ => Ok(found),
            };
            Some(Message::Extension(Box::new(Event::Newer {
                result,
                asked_for,
            })))
        });
    }

    pub(super) fn found_versions(
        &mut self,
        result: Result<Vec<(String, Option<String>)>>,
        asked_for: bool,
    ) {
        let versions = match result {
            Ok(versions) => versions,
            Err(e) if asked_for => return self.error(format!("{e:#}")),
            Err(e) => return self.log("extensions", &format!("{e:#}")),
        };
        let missing: Vec<String> = versions
            .iter()
            .filter(|(_, version)| version.is_none())
            .map(|(id, _)| id.clone())
            .collect();
        self.state.extension_updates = versions
            .into_iter()
            .filter_map(|(id, version)| Some((id, version?)))
            .collect();
        self.state.extensions_checked = seconds_now();
        let current: Vec<(String, String)> = self
            .updates()
            .map(|(id, version)| (id.to_owned(), version.to_owned()))
            .collect();
        self.state.extension_updates = current.into_iter().collect();
        self.save_state();
        if asked_for {
            self.notify(match self.count_updates() {
                0 if !missing.is_empty() => format!(
                    "There are no updates. Open VSX does not have {}.",
                    missing.join(", ")
                ),
                0 => "All extensions are up to date.".to_owned(),
                1 => "There is an update for 1 extension.".to_owned(),
                n => format!("There are updates for {n} extensions."),
            });
        }
    }
}

/// Opens an address in the browser. Extensions decide what links say, so only safe kinds work.
pub fn open_link(address: &str) -> Result<()> {
    let is_safe = ["https://", "http://", "mailto:"].iter().any(|kind| {
        address
            .get(..kind.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(kind))
    });
    ensure!(is_safe, "Delta does not open links like {address}");
    webbrowser::open(address).map_err(|e| anyhow::anyhow!("Could not open {address}: {e}"))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// The program with one extension, which has a color theme, an icon theme and snippets.
    fn app(dir: &Path, settings: &str) -> App {
        let extension = dir.join("extensions/a.b-1.0.0");
        fs::create_dir_all(&extension).unwrap();
        let package = r#"{"publisher": "a", "name": "b", "version": "1.0.0", "contributes": {
            "themes": [{"label": "Mine", "uiTheme": "vs", "path": "./theme.json"}],
            "iconThemes": [{"id": "icons", "label": "Icons", "path": "./icons.json"}],
            "snippets": [{"language": "rust", "path": "./rust.json"}]}}"#;
        for (name, text) in [
            ("package.json", package),
            ("icons.json", "{}"),
            ("rust.json", "{}"),
        ] {
            fs::write(extension.join(name), text).unwrap();
        }
        let theme = r##"{"colors": {"editor.background": "#ABCDEF"}}"##;
        fs::write(extension.join("theme.json"), theme).unwrap();
        fs::write(dir.join("settings.json"), settings).unwrap();
        let launch = crate::ui::Launch {
            folder: None,
            files: Vec::new(),
            fresh: true,
            paths: crate::core::settings::Paths::inside(dir),
        };
        App::new(&egui::Context::default(), launch)
    }

    #[test]
    fn a_disabled_extension_takes_its_themes_along() {
        let dir = tempfile::tempdir().unwrap();
        let settings = r#"{"workbench.colorTheme": "Mine", "workbench.iconTheme": "icons"}"#;
        let mut app = app(dir.path(), settings);
        assert_eq!((&*app.theme.name, app.theme.dark), ("Mine", false));
        assert_eq!(
            app.theme.editor_bg,
            egui::Color32::from_rgb(0xAB, 0xCD, 0xEF)
        );
        assert!(app.file_icons.file.is_some());
        assert_eq!(app.extensions.snippet_files("rust").len(), 1);
        assert!(app.extensions.snippet_files("python").is_empty());

        app.enable_extension("A.B", false);
        assert_eq!(&*app.theme.name, LIGHT, "light like the one before");
        assert_eq!(
            (app.settings.color_theme.as_str(), &app.file_icons.file),
            (LIGHT, &None)
        );
        assert_eq!(app.settings.icon_theme, crate::core::settings::SETI);
        assert!(app.extensions.snippet_files("rust").is_empty());
        assert_eq!(app.toasts.errors().count(), 0);
    }

    #[test]
    fn a_missing_theme_is_explained_and_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), r#"{"workbench.colorTheme": "Mine"}"#);
        app.set_theme("Nothing");
        assert_eq!(&*app.theme.name, DARK);
        assert_eq!(app.toasts.errors().count(), 1);
        app.extensions_changed();
        assert_eq!(&*app.theme.name, "Mine", "as the settings say");
    }

    fn manifest(id: &str) -> Manifest {
        Manifest {
            id: id.to_owned(),
            ..Manifest::default()
        }
    }

    fn plan(id: &str, extras: &[&str]) -> Arc<Plan> {
        Arc::new(Plan {
            main: Details {
                manifest: manifest(id),
                ..Details::default()
            },
            extras: extras.iter().map(|id| manifest(id)).collect(),
            is_empty_pack: false,
        })
    }

    fn question(id: &str, plan: Option<Arc<Plan>>) -> Question {
        Question {
            id: id.to_owned(),
            name: id.to_owned(),
            old: None,
            plan,
            step: Step::Unsupported,
            is_warned: false,
            with_extras: None,
        }
    }

    fn next_question(app: &mut App) -> Option<Question> {
        match app.extensions.questions.pop_front()? {
            Dialog::Extension(question) => Some(question),
            _ => None,
        }
    }

    #[test]
    fn programs_are_installed_after_the_question() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "");
        app.install("charliermarsh.ruff");
        let asked = next_question(&mut app).expect("asks right after the click");
        assert_eq!(asked.step, Step::Trust);
        assert!(app.extensions.jobs.is_empty(), "nothing happens before");
        assert!(app.state.trusted_publishers.is_empty());

        // What comes along is only known later, and may need trust too.
        app.state.trusted_publishers.push("charliermarsh".into());
        app.ask(question(
            "charliermarsh.ruff",
            Some(plan("charliermarsh.ruff", &["a.theme", "golang.Go"])),
        ));
        let asked = next_question(&mut app).unwrap();
        assert_eq!(asked.step, Step::Extras);
        app.answer_question(asked, 0);
        let asked = next_question(&mut app).unwrap();
        assert_eq!(asked.step, Step::Trust);
        assert_eq!(app.untrusted(&asked), ["golang"]);
        assert!(app.extensions.jobs.is_empty());
    }

    #[test]
    fn a_pack_of_which_nothing_works_is_not_praised() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "");
        let mut plan = plan("a.pack", &[]);
        Arc::get_mut(&mut plan).unwrap().is_empty_pack = true;
        app.ask(question("a.pack", Some(plan)));
        let asked = next_question(&mut app).unwrap();
        assert_eq!(asked.step, Step::Unsupported);
        assert!(app.question_content(&asked).detail.contains("none of them"));
    }

    #[test]
    fn a_canceled_job_is_gone_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "");
        let job = app.add_job("a.new", "New", "Preparing...");
        app.cancel_install("A.New");
        assert!(app.extensions.jobs.is_empty() && job.is_canceled());
        // The same one again: the answer to the first must not end the second.
        let second = app.add_job("a.new", "New", "Preparing...");
        app.prepared(question("a.new", None), &job, Ok(Some(plan("a.new", &[]))));
        app.installed("a.new", &job, Err(anyhow::anyhow!("canceled")), true);
        assert!(Arc::ptr_eq(app.extensions.job("a.new").unwrap(), &second));
        assert!(app.extensions.questions.is_empty());
        assert_eq!(app.toasts.errors().count(), 0);
    }

    #[test]
    fn an_extension_without_its_server_is_incomplete() {
        let dir = tempfile::tempdir().unwrap();
        let mut extension = Installed {
            manifest: manifest("vscode.typescript-language-features"),
            dir: dir.path().to_path_buf(),
            enabled: true,
        };
        assert!(is_incomplete(&extension));
        fs::create_dir(dir.path().join("server")).unwrap();
        assert!(!is_incomplete(&extension));
        extension.manifest = manifest("a.theme");
        extension.dir = dir.path().join("nowhere");
        assert!(!is_incomplete(&extension));
    }

    #[test]
    fn versions_are_compared_by_number() {
        assert!(is_newer("1.10.0", "1.9.3"));
        assert!(is_newer("2.0.0", "1.99.99"));
        assert!(!is_newer("1.9.3", "1.9.3"));
        assert!(!is_newer("1.9.3-beta", "1.9.3"));
        assert!(!is_newer("", "0.0.1"));
    }

    #[test]
    fn only_programs_need_trust() {
        let mut question = question(
            "a.theme",
            Some(plan("a.theme", &["golang.Go", "Golang.go"])),
        );
        assert!(question.publishers().is_empty());
        question.with_extras = Some(true);
        assert_eq!(question.publishers(), ["golang"]);
    }

    #[test]
    fn progress_covers_all_downloads() {
        let job = Job::default();
        let steps = Steps {
            job: &job,
            at: 1,
            count: 2,
        };
        assert_eq!(job.done(), None);
        steps.report(0, None);
        assert_eq!(job.done(), Some(0.5));
        steps.report(50, Some(100));
        assert_eq!(job.done(), Some(0.75));
    }

    #[test]
    fn unsafe_links_are_refused() {
        for address in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "vscode:x",
            "--help",
            "é",
        ] {
            assert!(open_link(address).is_err(), "{address}");
        }
    }
}
