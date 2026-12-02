use std::collections::HashMap;
use std::io::{self, Stdout};
use std::path::PathBuf;
use std::time::Duration;

use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame, Terminal,
};

use std::sync::mpsc::Receiver;

use super::config;
use super::connect::{do_connect, expand_key_path, ConnectConfig};
use super::probe::{self, ProbeState, Prober};
use super::ssh_config;
use super::storage::{kr_delete, load_sessions, save_sessions, sessions_mtime, Session};
use super::update::{self, InstallSource, UpdateInfo};
use crate::tui_core::theme;
use crate::tui_core::theme::{style_dim, style_error, style_header, style_select};
use crate::tui_core::{draw_desc, draw_footer, draw_header, FlashKind};

/// Interval between full probe sweeps, and per-host connect timeout.
const PROBE_INTERVAL: Duration = Duration::from_secs(5);
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

// ── screens ───────────────────────────────────────────────────────────────────

#[derive(Debug, PartialEq)]
enum SsmScreen {
    List,
    Form,
    Search,
    Help,
    About,
    ConfirmDelete,
    TagPick,
    Update,
}

// ── which-key menu ──────────────────────────────────────────────────────────────
//
// A transient leader-key popup: press a prefix key on the list, a small box appears
// in the bottom-right listing the next keys, press one to act (or esc to dismiss).

#[derive(Debug, Clone, Copy, PartialEq)]
enum WhichKey {
    /// Top-level actions leader (opened with space): delete, yank, settings, help.
    Actions,
    /// Settings submenu, reachable from Actions via `s`.
    Settings,
    /// Theme picker, reachable from Settings via `t`.
    Theme,
}

/// One selectable line in a which-key popup.
struct MenuRow {
    key: &'static str,
    desc: String,
}

impl WhichKey {
    fn title(self) -> &'static str {
        match self {
            WhichKey::Actions => " actions ",
            WhichKey::Settings => " settings ",
            WhichKey::Theme => " theme ",
        }
    }

    fn rows(self, app: &SsmApp) -> Vec<MenuRow> {
        match self {
            WhichKey::Actions => vec![
                MenuRow {
                    key: "h",
                    desc: "add/update hosts entry".to_string(),
                },
                MenuRow {
                    key: "H",
                    desc: "remove hosts entry".to_string(),
                },
                MenuRow {
                    key: "d",
                    desc: "delete".to_string(),
                },
                MenuRow {
                    key: "y",
                    desc: "yank host".to_string(),
                },
                MenuRow {
                    key: "T",
                    desc: "filter by tag".to_string(),
                },
                MenuRow {
                    key: "i",
                    desc: "import ssh config".to_string(),
                },
                MenuRow {
                    key: "s",
                    desc: "settings \u{203a}".to_string(),
                },
                MenuRow {
                    key: "v",
                    desc: "about ssm / version".to_string(),
                },
                MenuRow {
                    key: "?",
                    desc: "help".to_string(),
                },
            ],
            WhichKey::Settings => vec![
                MenuRow {
                    key: "h",
                    desc: format!("herdr   {}", if app.cfg.use_herdr { "on" } else { "off" }),
                },
                MenuRow {
                    key: "p",
                    desc: format!("probe   {}", if app.probe_enabled { "on" } else { "off" }),
                },
                MenuRow {
                    key: "b",
                    desc: format!("biometric  {}", if app.biometric { "on" } else { "off" }),
                },
                MenuRow {
                    key: "t",
                    desc: "theme \u{203a}".to_string(),
                },
            ],
            // One row per theme; the active one is marked with a dot.
            WhichKey::Theme => theme::THEMES
                .iter()
                .map(|t| {
                    let mark = if t.name == app.theme { " \u{25cf}" } else { "" };
                    MenuRow {
                        key: t.key,
                        desc: format!("{}{}", t.name, mark),
                    }
                })
                .collect(),
        }
    }
}

// ── form ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
enum FormMode {
    Add,
    Edit,
}

#[derive(Debug, Clone)]
enum HostsRequest {
    Add { address: String, alias: String },
    Remove { alias: String },
}

const FIELD_LABELS: &[&str] = &[
    "Name",
    "Host",
    "User",
    "Port",
    "ProxyJump",
    "Tags",
    "Password",
    "Identity File",
];
const FIELD_COUNT: usize = FIELD_LABELS.len();
// Field indices into `FormState::fields`, kept in sync with FIELD_LABELS.
const F_PORT: usize = 3;
const F_JUMP: usize = 4;
const F_TAGS: usize = 5;
const F_PASS: usize = 6;
const F_IDENTITY: usize = 7;

struct FormState {
    fields: [String; FIELD_COUNT],
    cursor: usize,
    mode: FormMode,
    edit_idx: Option<usize>,
    /// When true the selected field has keyboard focus and captures text input.
    /// When false the form is in navigation mode (j/k move between fields).
    focused: bool,
    ssh_config_alias: Option<String>,
}

impl FormState {
    fn new_add() -> Self {
        Self {
            fields: [
                String::new(),    // Name
                String::new(),    // Host
                String::new(),    // User
                "22".to_string(), // Port
                String::new(),    // ProxyJump
                String::new(),    // Tags
                String::new(),    // Password
                String::new(),    // Identity File
            ],
            cursor: 0,
            mode: FormMode::Add,
            edit_idx: None,
            focused: false,
            ssh_config_alias: None,
        }
    }

    fn from_session(s: &Session, idx: usize) -> Self {
        Self {
            fields: [
                s.name.clone(),
                s.host.clone(),
                s.user.clone(),
                s.port.to_string(),
                s.proxy_jump.clone().unwrap_or_default(),
                s.tags.join(", "),
                s.password.clone(),
                s.identity_file
                    .as_deref()
                    .and_then(|p| p.to_str())
                    .unwrap_or_default()
                    .to_string(),
            ],
            cursor: 0,
            mode: FormMode::Edit,
            edit_idx: Some(idx),
            focused: false,
            ssh_config_alias: s.ssh_config_alias.clone(),
        }
    }

    fn to_session(&self) -> Option<Session> {
        let name = self.fields[0].trim().to_string();
        let host = self.fields[1].trim().to_string();
        let user = self.fields[2].trim().to_string();
        if name.is_empty() || host.is_empty() {
            return None;
        }
        let port = self.fields[F_PORT].trim().parse::<u16>().ok()?;

        let jump = self.fields[F_JUMP].trim();
        let proxy_jump = if jump.is_empty() {
            None
        } else {
            Some(jump.to_string())
        };

        let key = self.fields[F_IDENTITY].trim();
        let identity_file = if key.is_empty() {
            None
        } else {
            let p = PathBuf::from(key);
            Some(expand_key_path(&p))
        };

        Some(Session {
            name,
            host,
            user,
            port,
            tags: parse_tags(&self.fields[F_TAGS]),
            proxy_jump,
            identity_file,
            ssh_config_alias: self.ssh_config_alias.clone(),
            password: self.fields[F_PASS].clone(),
        })
    }

    fn validate(&self) -> Option<String> {
        if self.fields[0].trim().is_empty() {
            return Some("Name is required".to_string());
        }
        if self.fields[1].trim().is_empty() {
            return Some("Host is required".to_string());
        }
        if self.fields[F_PORT].trim().parse::<u16>().is_err() {
            return Some("Port must be 1-65535".to_string());
        }
        if !self.fields[F_IDENTITY].trim().is_empty() {
            let p = PathBuf::from(self.fields[F_IDENTITY].trim());
            let key = expand_key_path(&p);
            if !key.is_file() {
                return Some(format!("Identity file not found: {}", key.display()));
            }
        }
        None
    }
}

/// Split a comma/whitespace-separated tag string into normalized, de-duplicated tags.
fn parse_tags(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in raw.split([',', ' ', '\t']) {
        let t = t.trim();
        if !t.is_empty() && !out.iter().any(|e| e == t) {
            out.push(t.to_string());
        }
    }
    out
}

// ── main app struct ───────────────────────────────────────────────────────────

pub struct SsmApp {
    sessions: Vec<Session>,
    cfg: ConnectConfig,
    idx: usize,
    screen: SsmScreen,
    menu: Option<WhichKey>,
    theme: String,
    flash: Option<(String, FlashKind)>,
    form: FormState,
    search_query: String,
    filter_active: bool,
    /// Active tag filter (a "group" view); `None` shows all tags.
    tag_filter: Option<String>,
    /// Cursor for the tag-picker screen.
    tag_idx: usize,
    visible: Vec<usize>,
    count_buf: String,
    pending_g: bool,
    last_mtime: f64,
    should_quit: bool,
    connect_target: Option<Session>,
    hosts_request: Option<HostsRequest>,
    /// Opt-in: require biometric verification before revealing a password.
    biometric: bool,
    // ── reachability probing ──
    probe_enabled: bool,
    /// Background prober; `None` in tests and until [`run_ssm`] spawns it.
    prober: Option<Prober>,
    /// Per-host probe state keyed by `"host:port"`.
    probes: HashMap<String, ProbeState>,
    // ── self-update ──
    /// Whether periodic update checks are enabled.
    update_check: bool,
    /// Minutes between update checks.
    update_frequency: u64,
    update_channel: config::UpdateChannel,
    /// How ssm was installed — gates whether self-replace is allowed.
    install_source: InstallSource,
    /// A newer release, once the background check finds one.
    update_info: Option<UpdateInfo>,
    update_error: Option<String>,
    update_prompt_visible: bool,
    /// Pending background check result; drained each frame.
    update_check_rx: Option<Receiver<anyhow::Result<Option<UpdateInfo>>>>,
    /// Pending apply result while a download is in flight.
    update_apply_rx: Option<Receiver<anyhow::Result<()>>>,
    /// True while the binary swap is downloading/installing.
    update_applying: bool,
    /// True once the swap succeeded — the update view then asks for a restart.
    update_done: bool,
}

impl SsmApp {
    fn new(cfg: config::SsmConfig) -> Self {
        let sessions = load_sessions().unwrap_or_default();
        let last_mtime = sessions_mtime();
        let count = sessions.len();
        Self {
            sessions,
            cfg: ConnectConfig {
                use_herdr: cfg.use_herdr,
                ssh_connect_timeout: cfg.ssh_connect_timeout,
                ssh_control_master: cfg.ssh_control_master,
                ssh_control_persist: cfg.ssh_control_persist,
                ssh_control_path: cfg.ssh_control_path.clone(),
            },
            idx: 0,
            screen: SsmScreen::List,
            menu: None,
            theme: cfg.theme,
            flash: None,
            form: FormState::new_add(),
            search_query: String::new(),
            filter_active: false,
            tag_filter: None,
            tag_idx: 0,
            visible: (0..count).collect(),
            count_buf: String::new(),
            pending_g: false,
            last_mtime,
            should_quit: false,
            connect_target: None,
            hosts_request: None,
            biometric: cfg.biometric_unlock,
            probe_enabled: cfg.probe,
            prober: None,
            probes: HashMap::new(),
            update_check: cfg.update_check,
            update_frequency: cfg.update_frequency,
            update_channel: cfg.update_channel,
            install_source: update::install_source(),
            update_info: None,
            update_error: None,
            update_prompt_visible: false,
            update_check_rx: None,
            update_apply_rx: None,
            update_applying: false,
            update_done: false,
        }
    }

    /// Drain any finished background update work (check + apply). Returns true
    /// if any update state changed (screen needs redraw).
    fn pump_update(&mut self) -> bool {
        let mut dirty = false;
        if let Some(rx) = &self.update_check_rx {
            if let Ok(result) = rx.try_recv() {
                match result {
                    Ok(Some(info)) => {
                        self.update_error = None;
                        self.update_info = Some(info);
                        self.update_prompt_visible = true;
                    }
                    Ok(None) => {
                        self.update_error = None;
                        self.update_info = None;
                    }
                    Err(error) => self.update_error = Some(format!("{error:#}")),
                }
                self.update_check_rx = None;
                dirty = true;
            }
        }
        // A finished apply flips us into the "restart ssm" state or flashes why
        // it failed.
        if let Some(rx) = &self.update_apply_rx {
            if let Ok(result) = rx.try_recv() {
                self.update_applying = false;
                self.update_apply_rx = None;
                match result {
                    Ok(()) => self.update_done = true,
                    Err(e) => {
                        self.flash = Some((format!("✗ Update failed: {e}"), FlashKind::Error))
                    }
                }
                dirty = true;
            }
        }
        dirty
    }

    /// Kick off applying the pending update on a background thread.
    fn start_update_apply(&mut self) {
        if self.update_applying || self.update_done {
            return;
        }
        if let Some(info) = self.update_info.clone() {
            self.update_applying = true;
            self.update_apply_rx = Some(update::spawn_apply(info));
        }
    }

    /// Distinct tags across all sessions, sorted, for the tag-picker.
    fn all_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = Vec::new();
        for s in &self.sessions {
            for t in &s.tags {
                if !tags.iter().any(|e| e == t) {
                    tags.push(t.clone());
                }
            }
        }
        tags.sort();
        tags
    }

    /// Push the current host list to the prober (or clear it when probing is off).
    fn sync_probe_targets(&self) {
        if let Some(p) = &self.prober {
            let targets = if self.probe_enabled {
                self.sessions
                    .iter()
                    .map(|s| (s.host.clone(), s.port))
                    .collect()
            } else {
                Vec::new()
            };
            p.set_targets(targets);
        }
    }

    /// Drain any fresh probe results into the state map. Returns true if new
    /// results were applied (screen needs redraw).
    fn pump_probes(&mut self) -> bool {
        if let Some(p) = &self.prober {
            let results = p.drain();
            if !results.is_empty() {
                probe::apply_results(&mut self.probes, results);
                return true;
            }
        }
        false
    }

    fn reload_if_changed(&mut self) {
        let mtime = sessions_mtime();
        if mtime > self.last_mtime {
            if let Ok(s) = load_sessions() {
                self.sessions = s;
                self.last_mtime = mtime;
                self.rebuild_visible();
                self.clamp_idx();
                self.sync_probe_targets();
            }
        }
    }

    fn rebuild_visible(&mut self) {
        let q = if self.filter_active && !self.search_query.is_empty() {
            Some(self.search_query.to_lowercase())
        } else {
            None
        };
        self.visible = self
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                // Tag "group" filter: session must carry the selected tag.
                if let Some(tag) = &self.tag_filter {
                    if !s.tags.iter().any(|t| t == tag) {
                        return false;
                    }
                }
                // Text search across name, host, user, and tags.
                match &q {
                    Some(q) => {
                        s.name.to_lowercase().contains(q.as_str())
                            || s.host.to_lowercase().contains(q.as_str())
                            || s.user.to_lowercase().contains(q.as_str())
                            || s.tags.iter().any(|t| t.to_lowercase().contains(q.as_str()))
                    }
                    None => true,
                }
            })
            .map(|(i, _)| i)
            .collect();
    }

    fn active_len(&self) -> usize {
        self.visible.len()
    }

    fn active_session(&self, display_idx: usize) -> Option<&Session> {
        let raw = self.visible.get(display_idx)?;
        self.sessions.get(*raw)
    }

    fn clamp_idx(&mut self) {
        let n = self.active_len();
        if n == 0 {
            self.idx = 0;
        } else {
            self.idx = self.idx.min(n - 1);
        }
    }

    fn take_count(&mut self) -> usize {
        let s = self.count_buf.trim().to_string();
        self.count_buf.clear();
        s.parse::<usize>().unwrap_or(1)
    }

    fn move_up(&mut self, n: usize) {
        self.idx = self.idx.saturating_sub(n);
    }

    fn move_down(&mut self, n: usize) {
        let max = self.active_len().saturating_sub(1);
        self.idx = (self.idx + n).min(max);
    }
}

// ── public entry point ────────────────────────────────────────────────────────

pub fn run_ssm(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    cfg: config::SsmConfig,
) -> anyhow::Result<()> {
    let mut app = SsmApp::new(cfg);

    // Spawn the background prober and prime it with the loaded hosts.
    app.prober = Some(Prober::spawn(PROBE_INTERVAL, PROBE_TIMEOUT));
    app.sync_probe_targets();

    // Kick off a throttled release check in the background (self-managed installs
    // only — package-manager installs defer to their manager).
    if app.update_check && app.install_source == InstallSource::SelfManaged {
        app.update_check_rx = Some(update::spawn_check(
            app.update_frequency,
            app.update_channel,
        ));
    }

    // Initial draw so the screen is populated before we wait for events.
    let mut dirty = true;

    loop {
        // Check for on-disk session changes.
        let sessions_before = app.sessions.len();
        app.reload_if_changed();
        if app.sessions.len() != sessions_before {
            app.sync_probe_targets();
            dirty = true;
        }

        // Drain background probe results.
        if app.pump_probes() {
            dirty = true;
        }

        // Drain background update results.
        if app.pump_update() {
            dirty = true;
        }

        // Redraw only when something actually changed.
        if dirty {
            terminal.draw(|f| render_ssm(f, &app))?;
            dirty = false;
        }

        // Poll for events — 100 ms when idle (10 wakeups/sec instead of 60),
        // shorter when we just drew and want to stay responsive to input.
        let poll_timeout = if dirty {
            Duration::from_millis(0)
        } else {
            Duration::from_millis(100)
        };
        if event::poll(poll_timeout)? {
            match event::read()? {
                Event::Key(key) => {
                    dirty = true;
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && key.code == KeyCode::Char('c')
                    {
                        break;
                    }
                    handle_ssm_key(&mut app, key);
                }
                Event::Resize(_, _) => {
                    dirty = true;
                }
                _ => {}
            }
        }

        // Draw again if an event made us dirty.
        if dirty {
            terminal.draw(|f| render_ssm(f, &app))?;
            dirty = false;
        }

        if app.should_quit {
            break;
        }

        if let Some(session) = app.connect_target.take() {
            do_connect_with_resume(terminal, &session, &app.cfg, app.biometric)?;
            dirty = true;
        }

        if let Some(request) = app.hosts_request.take() {
            let result = run_hosts_with_resume(terminal, request);
            app.flash = Some(match result {
                Ok(message) => (format!("✓ {message}"), FlashKind::Success),
                Err(error) => (format!("✗ Hosts file update failed: {error:#}"), FlashKind::Error),
            });
            dirty = true;
        }
    }
    Ok(())
}

fn run_hosts_with_resume(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    request: HostsRequest,
) -> anyhow::Result<String> {
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    println!("SSM needs administrator permission to edit /etc/hosts.");
    let exe = std::env::current_exe()?;
    let status = match request {
        HostsRequest::Add { address, alias } => std::process::Command::new("sudo")
            .arg(exe)
            .arg("__hosts-add")
            .arg(address)
            .arg(alias)
            .status(),
        HostsRequest::Remove { alias } => std::process::Command::new("sudo")
            .arg(exe)
            .arg("__hosts-remove")
            .arg(alias)
            .status(),
    };

    enable_raw_mode()?;
    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
    terminal.hide_cursor()?;
    terminal.clear()?;

    let status = status?;
    if !status.success() {
        anyhow::bail!("administrator command exited with {status}");
    }
    Ok("Hosts file updated".to_string())
}

fn do_connect_with_resume(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    session: &Session,
    cfg: &ConnectConfig,
    biometric: bool,
) -> anyhow::Result<()> {
    // Temporarily leave TUI
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    // Reveal the stored password now (lazily), applying the optional biometric
    // gate. A failed unlock aborts the connect rather than falling through.
    let mut session = session.clone();
    match crate::security::reveal(&session.name, biometric) {
        Ok(pw) => session.password = pw,
        Err(e) => {
            eprintln!("Unlock failed: {e}");
            println!("\nPress Enter to return to SSM…");
            let mut buf = String::new();
            io::stdin().read_line(&mut buf).ok();
            enable_raw_mode()?;
            execute!(terminal.backend_mut(), EnterAlternateScreen)?;
            terminal.hide_cursor()?;
            terminal.clear()?;
            return Ok(());
        }
    }

    println!(
        "Connecting to {}@{}:{} …\n",
        session.user, session.host, session.port
    );
    if let Err(e) = do_connect(&session, cfg) {
        eprintln!("\nConnection error: {e}");
    }

    println!("\nPress Enter to return to SSM…");
    let mut buf = String::new();
    io::stdin().read_line(&mut buf).ok();

    // Re-enter TUI
    enable_raw_mode()?;
    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
    terminal.hide_cursor()?;
    terminal.clear()?;
    Ok(())
}

// ── rendering ─────────────────────────────────────────────────────────────────

fn render_ssm(f: &mut Frame, app: &SsmApp) {
    let area = f.area();
    if area.width < 50 || area.height < 10 {
        let y = area.height / 2;
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Terminal too small — need at least 50×10",
                style_error(),
            ))),
            Rect {
                x: area.x,
                y: area.y + y,
                width: area.width,
                height: 1,
            },
        );
        return;
    }

    match &app.screen {
        SsmScreen::List => render_list(f, area, app),
        SsmScreen::Form => render_form(f, area, app),
        SsmScreen::Search => render_search(f, area, app),
        SsmScreen::Help => render_help(f, area, app),
        SsmScreen::About => render_about(f, area),
        SsmScreen::ConfirmDelete => render_list_with_confirm(f, area, app),
        SsmScreen::TagPick => render_tag_pick(f, area, app),
        SsmScreen::Update => render_update(f, area, app),
    }

    // The which-key popup overlays whatever screen is behind it.
    if let Some(menu) = app.menu {
        render_which_key(f, area, app, menu);
    }
    if app.update_prompt_visible && app.menu.is_none() && app.screen == SsmScreen::List {
        render_update_prompt(f, area, app);
    }
}

/// A non-modal notice: any normal key keeps working; U opens the update view.
fn render_update_prompt(f: &mut Frame, area: Rect, app: &SsmApp) {
    let Some(info) = &app.update_info else { return };
    if area.width < 42 || area.height < 8 {
        return;
    }
    let width = 58u16.min(area.width.saturating_sub(2));
    let height = 3;
    let rect = Rect {
        x: area.x + area.width.saturating_sub(width + 1),
        y: area.y + area.height.saturating_sub(height + 5),
        width,
        height,
    };
    f.render_widget(Clear, rect);
    let message = format!(" Update v{} available · U review · Esc later ", info.latest);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(message, style_select()))).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(style_header()),
        ),
        rect,
    );
}

/// A which-key leader popup, drawn as a small bordered box in the bottom-right,
/// floating just above the desc/footer chrome.
fn render_which_key(f: &mut Frame, area: Rect, app: &SsmApp, menu: WhichKey) {
    let title = menu.title();
    let rows = menu.rows(app);
    let esc_hint = "esc  close";

    // Widest line drives the inner width (rows, the esc hint, and the title).
    let content_w = rows
        .iter()
        .map(|r| r.key.len() + 2 + r.desc.len())
        .chain(std::iter::once(esc_hint.len()))
        .chain(std::iter::once(title.len()))
        .max()
        .unwrap_or(12);

    // +2 borders, +2 inner horizontal padding.
    let box_w = (content_w as u16 + 4).min(area.width.saturating_sub(2));
    // rows + the esc line + top/bottom border.
    let box_h = rows.len() as u16 + 1 + 2;

    let x = area.x + area.width.saturating_sub(box_w + 1);
    let y = area.y + area.height.saturating_sub(box_h + 4);
    let rect = Rect {
        x,
        y,
        width: box_w,
        height: box_h,
    };

    f.render_widget(Clear, rect);
    f.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_style(style_header())
            .title(Span::styled(title, style_header())),
        rect,
    );

    let inner_x = rect.x + 2;
    let inner_w = rect.width.saturating_sub(3);
    for (i, r) in rows.iter().enumerate() {
        let ly = rect.y + 1 + i as u16;
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!("{:<2}", r.key),
                    style_select().add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" {}", r.desc), ratatui::style::Style::default()),
            ])),
            Rect {
                x: inner_x,
                y: ly,
                width: inner_w,
                height: 1,
            },
        );
    }

    let esc_y = rect.y + 1 + rows.len() as u16;
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(esc_hint, style_dim()))),
        Rect {
            x: inner_x,
            y: esc_y,
            width: inner_w,
            height: 1,
        },
    );
}

fn render_list(f: &mut Frame, area: Rect, app: &SsmApp) {
    draw_header(f, area, " ssm ", "");
    render_session_rows(f, area, app, None);
    // A pending update takes precedence in the desc bar so it's hard to miss; the
    // tag filter (if any) otherwise shows there.
    let desc = match &app.tag_filter {
        Some(tag) => format!("tag: {tag}  (esc clears)"),
        None => String::new(),
    };
    draw_desc(f, area, &desc, app.flash.as_ref());
    draw_footer(
        f,
        area,
        " j/k move  enter connect  a add  e edit  / search  T tags  space menu  q quit ",
    );
}

fn render_list_with_confirm(f: &mut Frame, area: Rect, app: &SsmApp) {
    draw_header(f, area, " ssm ", "");
    render_session_rows(f, area, app, None);
    if let Some(s) = app.active_session(app.idx) {
        let msg = format!("Delete '{}'? y/n", s.name);
        draw_desc(f, area, &msg, None);
    }
    draw_footer(f, area, " y confirm  n cancel ");
}

fn render_session_rows(f: &mut Frame, area: Rect, app: &SsmApp, _highlight: Option<&str>) {
    let header_y = area.y + 2;
    if area.height < 5 {
        return;
    }

    // Fixed width reserved for the latency sparkline (matches probe HISTORY_CAP),
    // so the animation always has room and the TAGS column stays aligned.
    const SPARK_W: usize = 12;

    // Column header. The leading two spaces cover the cursor + status glyph.
    let hdr = format!(
        "    {:<20} {:<24} {:<6} {:<6} {:<sw$} {}",
        "NAME", "HOST", "PORT", "PING", "", "TAGS",
        sw = SPARK_W
    );
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(hdr, style_dim()))),
        Rect {
            x: area.x + 2,
            y: header_y,
            width: area.width.saturating_sub(4),
            height: 1,
        },
    );

    let list_y = header_y + 1;
    let list_h = area.height.saturating_sub(7) as usize;
    let start_row = if app.idx >= list_h {
        app.idx - list_h + 1
    } else {
        0
    };

    for (row, &raw_idx) in app.visible.iter().enumerate().skip(start_row).take(list_h) {
        let y = list_y + (row - start_row) as u16;
        if y + 4 >= area.y + area.height {
            break;
        }

        let Some(s) = app.sessions.get(raw_idx) else {
            continue;
        };
        let is_sel = row == app.idx;

        let base = if is_sel {
            style_select().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };

        let cursor = if is_sel { "▶ " } else { "  " };

        // Status glyph, colored by the latest probe (semantic colors, not themed).
        let (glyph, gcolor) = probe_indicator(app, s);

        let host_full = if s.user.is_empty() {
            s.host.clone()
        } else {
            format!("{}@{}", s.user, s.host)
        };
        // Middle-truncate the address so a long host keeps the grid aligned
        // (e.g. "userknown@us...ts.net") instead of overflowing its column.
        let host_col = truncate_middle(&host_full, 24);
        let name_trunc = truncate(&s.name, 20);

        let mut spans = vec![
            Span::styled(cursor, base),
            Span::styled(format!("{glyph} "), Style::default().fg(gcolor)),
            Span::styled(
                format!("{name_trunc:<20} {host_col:<24} {:<6} ", s.port),
                base,
            ),
        ];
        // Latency (or a dash when unreachable / not yet probed).
        spans.push(Span::styled(
            format!("{:<6}", probe_label(app, s)),
            style_dim(),
        ));
        // Latency-history sparkline in a fixed-width column so the TAGS column
        // stays put whether or not a sparkline has been collected yet.
        let mut spark = String::new();
        let mut spark_color = ratatui::style::Color::DarkGray;
        if app.probe_enabled {
            if let Some(state) = app.probes.get(&probe::key(&s.host, s.port)) {
                let sl = state.sparkline();
                if !sl.is_empty() {
                    spark_color = state
                        .last
                        .map(probe::latency_color)
                        .unwrap_or(ratatui::style::Color::DarkGray);
                    spark = sl;
                }
            }
        }
        spans.push(Span::styled(
            format!(" {spark:<sw$} ", sw = SPARK_W),
            Style::default().fg(spark_color),
        ));
        // Tags as dim chips.
        if !s.tags.is_empty() {
            spans.push(Span::styled(s.tags.join(" "), style_dim()));
        }

        f.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect {
                x: area.x + 2,
                y,
                width: area.width.saturating_sub(4),
                height: 1,
            },
        );
    }

    if app.active_len() == 0 {
        let msg = if app.tag_filter.is_some() {
            "No sessions match this tag. Press esc to clear the filter."
        } else {
            "No sessions. Press 'a' to add one."
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(msg, style_dim()))),
            Rect {
                x: area.x + 4,
                y: list_y,
                width: area.width.saturating_sub(8),
                height: 1,
            },
        );
    }
}

/// Truncate `s` to at most `max` chars (char-safe, avoids slicing mid-codepoint).
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

/// Truncate `s` to at most `max` chars, collapsing the middle into "..." so both
/// ends stay readable (char-safe). For very small `max` it falls back to a plain
/// head-truncation since an ellipsis wouldn't fit.
fn truncate_middle(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    if max <= 3 {
        return s.chars().take(max).collect();
    }
    let keep = max - 3;
    let front = keep.div_ceil(2);
    let back = keep - front;
    let head: String = s.chars().take(front).collect();
    let tail: String = s.chars().skip(count - back).collect();
    format!("{head}...{tail}")
}

/// Status glyph + color for a session's current probe state.
fn probe_indicator(app: &SsmApp, s: &Session) -> (&'static str, ratatui::style::Color) {
    if !app.probe_enabled {
        return (" ", ratatui::style::Color::Reset);
    }
    match app.probes.get(&probe::key(&s.host, s.port)) {
        Some(state) => state.indicator(),
        None => ("○", ratatui::style::Color::DarkGray),
    }
}

/// Latency label ("12ms", "—", or "…") for the ping column.
fn probe_label(app: &SsmApp, s: &Session) -> String {
    if !app.probe_enabled {
        return String::new();
    }
    match app.probes.get(&probe::key(&s.host, s.port)) {
        Some(state) => match state.last {
            Some(ms) => format!("{}ms", ms.round() as u64),
            None if state.seen => "—".to_string(),
            None => "…".to_string(),
        },
        None => "…".to_string(),
    }
}

fn render_form(f: &mut Frame, area: Rect, app: &SsmApp) {
    let title = match app.form.mode {
        FormMode::Add => " add session ",
        FormMode::Edit => " edit session ",
    };
    draw_header(f, area, title, "");

    let content_y = area.y + 2;
    let content_bottom = area.y + area.height.saturating_sub(5);
    let content_h = content_bottom.saturating_sub(content_y);
    let wide = area.width >= 100 && content_h >= 10;
    let medium = !wide && area.width >= 65 && content_h >= 14;
    let (fields_area, summary_area, compact_summary) = if wide {
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
            .split(Rect {
                x: area.x + 1,
                y: content_y,
                width: area.width.saturating_sub(2),
                height: content_h,
            });
        (columns[0], Some(columns[1]), false)
    } else if medium {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(9), Constraint::Length(5)])
            .split(Rect {
                x: area.x + 1,
                y: content_y,
                width: area.width.saturating_sub(2),
                height: content_h,
            });
        (rows[0], Some(rows[1]), true)
    } else {
        (
            Rect {
                x: area.x + 1,
                y: content_y,
                width: area.width.saturating_sub(2),
                height: content_h,
            },
            None,
            false,
        )
    };

    render_form_fields(f, fields_area, app);
    if let Some(summary_area) = summary_area {
        render_form_summary(f, summary_area, app, compact_summary);
    }

    if app.form.focused {
        draw_desc(
            f,
            area,
            "editing — type to edit  tab next field  enter/esc leave field",
            app.flash.as_ref(),
        );
        draw_footer(
            f,
            area,
            " type to edit  tab/shift-tab next/prev  enter/esc leave field ",
        );
    } else {
        draw_desc(
            f,
            area,
            "j/k · ↑/↓ navigate  enter edit field  S save  esc cancel",
            app.flash.as_ref(),
        );
        draw_footer(f, area, " j/k move  enter edit field  S save  esc cancel ");
    }
}

fn render_form_fields(f: &mut Frame, area: Rect, app: &SsmApp) {
    if area.height == 0 || area.width < 18 {
        return;
    }
    let mut lines = Vec::new();
    let available = area.height as usize;
    let mut start = 0;
    let mut end = FIELD_COUNT;
    if available < FIELD_COUNT + 2 {
        let visible = available.max(1).min(FIELD_COUNT);
        start = app.form.cursor.saturating_sub(visible / 2);
        start = start.min(FIELD_COUNT.saturating_sub(visible));
        end = (start + visible).min(FIELD_COUNT);
    }
    for i in start..end {
        if i == 0 {
            lines.push(Line::from(Span::styled(" CONNECTION", style_header())));
        } else if i == 5 {
            lines.push(Line::from(Span::styled(" OPTIONS", style_header())));
        }
        let selected = i == app.form.cursor;
        let editing = selected && app.form.focused;
        let value = &app.form.fields[i];
        let display = if i == F_PASS && !value.is_empty() {
            "•".repeat(value.chars().count())
        } else if value.is_empty() {
            "(optional)".to_string()
        } else {
            value.clone()
        };
        let label_style = if selected { style_select() } else { style_dim() };
        let value_style = if editing {
            style_select().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else if selected {
            Style::default().add_modifier(Modifier::BOLD)
        } else if value.is_empty() {
            style_dim()
        } else {
            Style::default()
        };
        let mark = if editing { "✎ " } else if selected { "› " } else { "  " };
        let required = if i == 0 || i == 1 { " *" } else { "" };
        let caret = if editing { " █" } else { "" };
        lines.push(Line::from(vec![
            Span::styled(mark, label_style),
            Span::styled(format!("{:<13}", format!("{}{}", FIELD_LABELS[i], required)), label_style),
            Span::styled(format!("{display}{caret}"), value_style),
        ]));
    }
    f.render_widget(Paragraph::new(lines), area);
}

fn render_form_summary(f: &mut Frame, area: Rect, app: &SsmApp, compact: bool) {
    if area.width < 20 || area.height < 5 {
        return;
    }
    let host = app.form.fields[1].trim();
    let user = app.form.fields[2].trim();
    let port = app.form.fields[F_PORT].trim();
    let target = if host.is_empty() {
        "<host>".to_string()
    } else if user.is_empty() {
        host.to_string()
    } else {
        format!("{user}@{host}")
    };
    let alias = app.form.ssh_config_alias.as_deref();
    if compact {
        let ready = !app.form.fields[0].trim().is_empty()
            && !host.is_empty()
            && port.parse::<u16>().is_ok();
        let status = if ready { "✓ ready" } else { "○ needs details" };
        let target_line = format!(" SSH  {target}  ·  port {}", if port.is_empty() { "<port>" } else { port });
        let lines = vec![
            Line::from(Span::styled(" LIVE PREVIEW", style_header())),
            Line::from(Span::styled(target_line, style_select())),
            Line::from(vec![
                Span::styled(format!(" {status}"), if ready { style_select() } else { style_dim() }),
                Span::styled("   ·   password hidden", style_dim()),
            ]),
        ];
        f.render_widget(Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: true }), area);
        return;
    }
    let title = Line::from(Span::styled(" LIVE CONNECTION", style_header()));
    let mut lines = vec![
        title,
        Line::from(Span::styled("┌─ SSH target", style_dim())),
        Line::from(vec![
            Span::styled("│  ", style_dim()),
            Span::styled(target, style_select().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![
            Span::styled("│  port ", style_dim()),
            Span::styled(if port.is_empty() { "<port>" } else { port }, Style::default()),
        ]),
    ];
    if !app.form.fields[F_JUMP].trim().is_empty() {
        lines.push(Line::from(vec![
            Span::styled("│  via ", style_dim()),
            Span::styled(app.form.fields[F_JUMP].trim(), Style::default()),
        ]));
    }
    lines.push(Line::from(Span::styled("└────────────", style_dim())));
    if let Some(alias) = alias {
        lines.push(Line::from(Span::styled(
            format!(" SSH config alias: {alias}"),
            style_dim(),
        )));
    }
    lines.push(Line::from(Span::styled(" READY TO SAVE", style_header())));
    let name_ok = !app.form.fields[0].trim().is_empty();
    let host_ok = !host.is_empty();
    let port_ok = port.parse::<u16>().is_ok();
    for (label, ready) in [("Name", name_ok), ("Host", host_ok), ("Port", port_ok)] {
        let (mark, style) = if ready { ("✓", style_select()) } else { ("○", style_dim()) };
        lines.push(Line::from(vec![
            Span::styled(format!(" {mark} "), style),
            Span::styled(label, if ready { Style::default() } else { style_dim() }),
        ]));
    }
    let identity = app.form.fields[F_IDENTITY].trim();
    if !identity.is_empty() {
        let key_exists = expand_key_path(&PathBuf::from(identity)).is_file();
        let (mark, style) = if key_exists { ("✓", style_select()) } else { ("!", style_error()) };
        lines.push(Line::from(vec![
            Span::styled(format!(" {mark} "), style),
            Span::styled("Identity file", if key_exists { Style::default() } else { style_error() }),
        ]));
    }
    lines.push(Line::from(Span::styled(
        " Password stays hidden",
        style_dim(),
    )));
    f.render_widget(Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: true }), area);
}

fn render_search(f: &mut Frame, area: Rect, app: &SsmApp) {
    draw_header(f, area, " search sessions ", "");
    render_session_rows(f, area, app, Some(&app.search_query));

    let prompt_y = area.y + area.height.saturating_sub(4);
    let q_display = format!("/ {}_", app.search_query);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(q_display, style_header()))),
        Rect {
            x: area.x + 2,
            y: prompt_y,
            width: area.width.saturating_sub(4),
            height: 1,
        },
    );

    draw_footer(f, area, " type to filter  enter apply  esc cancel ");
}

fn render_tag_pick(f: &mut Frame, area: Rect, app: &SsmApp) {
    draw_header(f, area, " filter by tag ", "");

    let tags = app.all_tags();
    let list_y = area.y + 3;

    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!("  {:<20}sessions", "TAG"),
            style_dim(),
        ))),
        Rect {
            x: area.x + 2,
            y: area.y + 2,
            width: area.width.saturating_sub(4),
            height: 1,
        },
    );

    if tags.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "No tags yet — add some when editing a session.",
                style_dim(),
            ))),
            Rect {
                x: area.x + 4,
                y: list_y,
                width: area.width.saturating_sub(8),
                height: 1,
            },
        );
    }

    for (i, tag) in tags.iter().enumerate() {
        let y = list_y + i as u16;
        if y + 4 >= area.y + area.height {
            break;
        }
        let is_sel = i == app.tag_idx;
        let count = app
            .sessions
            .iter()
            .filter(|s| s.tags.iter().any(|t| t == tag))
            .count();
        let cursor = if is_sel { "▶ " } else { "  " };
        let style = if is_sel {
            style_select().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(cursor, style),
                Span::styled(format!("{tag:<20}"), style),
                Span::styled(format!("{count}"), style_dim()),
            ])),
            Rect {
                x: area.x + 2,
                y,
                width: area.width.saturating_sub(4),
                height: 1,
            },
        );
    }

    draw_desc(f, area, "pick a tag to view that group", app.flash.as_ref());
    draw_footer(f, area, " j/k move  enter apply  c clear filter  esc back ");
}

fn render_help(f: &mut Frame, area: Rect, app: &SsmApp) {
    draw_header(f, area, " ssm help ", "");
    let lines: &[(&str, &str)] = &[
        ("Navigation", ""),
        ("  j / k", "move up/down"),
        ("  gg / G", "go to first/last"),
        ("  C-d / C-u", "half page down/up"),
        ("  C-f / C-b", "full page down/up"),
        ("", ""),
        ("Actions", ""),
        ("  enter", "connect to session"),
        ("  a", "add new session"),
        ("  e", "edit selected session"),
        ("  D", "delete session (prompts)"),
        ("  d d", "delete session (prompts)"),
        ("  y", "yank (copy) host to clipboard"),
        ("  /", "search/filter (matches tags too)"),
        ("  T", "filter by tag (group view)"),
        ("  i", "import hosts from ~/.ssh/config"),
        ("  s", "settings menu (h herdr, p probe, t theme)"),
        ("  space, v", "open About ssm and view the version"),
        ("  u", "reload sessions from disk"),
        ("  U", "check for / apply ssm updates"),
        ("  ?", "this help screen"),
        ("  q", "quit SSM"),
        ("", ""),
        ("Reachability", ""),
        ("  ● green", "reachable, low latency"),
        ("  ● yellow", "reachable, higher latency"),
        ("  ● red", "unreachable"),
        ("  ○ gray", "not probed yet"),
    ];

    for (i, (key, val)) in lines.iter().enumerate() {
        let y = area.y + 2 + i as u16;
        if y + 4 >= area.y + area.height {
            break;
        }
        if key.is_empty() {
            continue;
        }
        let style = if val.is_empty() {
            style_header().add_modifier(Modifier::BOLD)
        } else {
            ratatui::style::Style::default()
        };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(format!("{:<26}", key), style),
                Span::styled(*val, style_dim()),
            ])),
            Rect {
                x: area.x + 2,
                y,
                width: area.width.saturating_sub(4),
                height: 1,
            },
        );
    }

    draw_desc(f, area, "", app.flash.as_ref());
    draw_footer(f, area, " q back ");
}

fn render_about(f: &mut Frame, area: Rect) {
    let width = 54u16.min(area.width.saturating_sub(2));
    let height = 12u16.min(area.height.saturating_sub(2));
    if width < 24 || height < 7 {
        return;
    }
    let rect = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    f.render_widget(Clear, rect);
    let lines = vec![
        Line::from(Span::styled(
            "ssm",
            style_header().add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!("Version {}", update::CURRENT),
            style_select().add_modifier(Modifier::BOLD),
        )),
        Line::from("SSH Session Manager"),
        Line::from(""),
        Line::from(Span::styled(
            "Manage and connect to your SSH hosts.",
            style_dim(),
        )),
        Line::from(""),
        Line::from(Span::styled("esc  close", style_dim())),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .alignment(ratatui::layout::Alignment::Center)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(style_header())
                    .title(" About ssm "),
            ),
        rect,
    );
}

fn handle_about_key(app: &mut SsmApp, key: KeyEvent) {
    if matches!(key.code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter) {
        app.screen = SsmScreen::List;
    }
}

/// The self-update view: current vs. latest, and an action to apply. What it
/// shows depends on install source and how far the background work has gotten.
fn render_update(f: &mut Frame, area: Rect, app: &SsmApp) {
    draw_header(f, area, " ssm update ", "");

    let mut lines: Vec<Line> = Vec::new();
    let bold = style_header().add_modifier(Modifier::BOLD);

    lines.push(Line::from(vec![
        Span::styled(format!("{:<12}", "current"), bold),
        Span::styled(format!("v{}", update::CURRENT), style_dim()),
    ]));
    lines.push(Line::from(vec![
        Span::styled(format!("{:<12}", "channel"), bold),
        Span::styled(
            match app.update_channel {
                config::UpdateChannel::Stable => "stable",
                config::UpdateChannel::Beta => "beta",
            },
            style_dim(),
        ),
    ]));

    // Footer hint tracks which actions are live in the current state.
    let footer = if app.update_done {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "✓ Updated — restart ssm to run the new version.",
            style_select(),
        )));
        " q back "
    } else if app.update_applying {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Downloading and installing… this can take a moment.",
            bold,
        )));
        " q back "
    } else if let Some(msg) = app.install_source.defer_message() {
        // Package-manager install: never self-replace, just point at the manager.
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("Installed via a package manager — {msg}."),
            style_dim(),
        )));
        " q back "
    } else if let Some(info) = &app.update_info {
        lines.push(Line::from(vec![
            Span::styled(format!("{:<12}", "latest"), bold),
            Span::styled(format!("v{}", info.latest), style_select()),
        ]));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "A newer release is available.",
            style_header(),
        )));
        " a apply update  r re-check  q back "
    } else if app.update_check_rx.is_some() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Checking for updates…",
            style_dim(),
        )));
        " q back "
    } else if let Some(error) = &app.update_error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Update check failed:",
            style_error(),
        )));
        lines.push(Line::from(Span::styled(error.clone(), style_dim())));
        " r retry  q back "
    } else {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "You're on the latest version.",
            style_dim(),
        )));
        " r re-check  q back "
    };

    for (i, line) in lines.into_iter().enumerate() {
        let y = area.y + 2 + i as u16;
        if y + 4 >= area.y + area.height {
            break;
        }
        f.render_widget(
            Paragraph::new(line),
            Rect {
                x: area.x + 2,
                y,
                width: area.width.saturating_sub(4),
                height: 1,
            },
        );
    }

    draw_desc(f, area, "", app.flash.as_ref());
    draw_footer(f, area, footer);
}

// ── key handling ──────────────────────────────────────────────────────────────

fn handle_ssm_key(app: &mut SsmApp, key: KeyEvent) {
    if app.update_prompt_visible && app.screen == SsmScreen::List && app.menu.is_none() {
        app.update_prompt_visible = false;
        if matches!(key.code, KeyCode::Char('u') | KeyCode::Char('U')) {
            app.screen = SsmScreen::Update;
            return;
        }
        if key.code == KeyCode::Esc {
            return;
        }
    }
    // A which-key popup captures all input until it's dismissed or acted on.
    if let Some(menu) = app.menu {
        handle_which_key(app, menu, key);
        return;
    }

    match &app.screen {
        SsmScreen::List => handle_list_key(app, key),
        SsmScreen::Form => handle_form_key(app, key),
        SsmScreen::Search => handle_search_key(app, key),
        SsmScreen::Help => handle_help_key(app, key),
        SsmScreen::About => handle_about_key(app, key),
        SsmScreen::Update => handle_update_key(app, key),
        SsmScreen::ConfirmDelete => handle_confirm_key(app, key),
        SsmScreen::TagPick => handle_tag_pick_key(app, key),
    }
}

fn handle_which_key(app: &mut SsmApp, menu: WhichKey, key: KeyEvent) {
    match menu {
        WhichKey::Actions => match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                app.menu = None;
            }
            KeyCode::Char('h') => {
                app.menu = None;
                request_hosts_add(app);
            }
            KeyCode::Char('H') => {
                app.menu = None;
                request_hosts_remove(app);
            }
            KeyCode::Char('d') => {
                app.menu = None;
                request_delete(app);
            }
            KeyCode::Char('y') => {
                app.menu = None;
                yank_selected(app);
            }
            KeyCode::Char('T') => {
                app.menu = None;
                open_tag_pick(app);
            }
            KeyCode::Char('i') => {
                app.menu = None;
                import_ssh_config(app);
            }
            // Descend into the settings submenu (stay in the popup).
            KeyCode::Char('s') => {
                app.menu = Some(WhichKey::Settings);
            }
            KeyCode::Char('v') => {
                app.menu = None;
                app.screen = SsmScreen::About;
            }
            KeyCode::Char('?') => {
                app.menu = None;
                app.screen = SsmScreen::Help;
            }
            _ => {}
        },
        WhichKey::Settings => match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                app.menu = None;
            }
            KeyCode::Char('h') => {
                app.cfg.use_herdr = !app.cfg.use_herdr;
                let state = if app.cfg.use_herdr {
                    "enabled"
                } else {
                    "disabled"
                };
                match persist_config(app) {
                    Ok(()) => app.flash = Some((format!("✓ herdr {state}"), FlashKind::Success)),
                    Err(e) => app.flash = Some((format!("✗ Save failed: {e}"), FlashKind::Error)),
                }
                app.menu = None;
            }
            KeyCode::Char('p') => {
                app.probe_enabled = !app.probe_enabled;
                app.sync_probe_targets();
                let state = if app.probe_enabled {
                    "enabled"
                } else {
                    "disabled"
                };
                match persist_config(app) {
                    Ok(()) => app.flash = Some((format!("✓ probing {state}"), FlashKind::Success)),
                    Err(e) => app.flash = Some((format!("✗ Save failed: {e}"), FlashKind::Error)),
                }
                app.menu = None;
            }
            KeyCode::Char('b') => {
                app.biometric = !app.biometric;
                let state = if app.biometric { "enabled" } else { "disabled" };
                match persist_config(app) {
                    Ok(()) => {
                        app.flash = Some((format!("✓ biometric unlock {state}"), FlashKind::Success))
                    }
                    Err(e) => app.flash = Some((format!("✗ Save failed: {e}"), FlashKind::Error)),
                }
                app.menu = None;
            }
            // Descend into the theme picker (stay in the popup).
            KeyCode::Char('t') => {
                app.menu = Some(WhichKey::Theme);
            }
            _ => {}
        },
        WhichKey::Theme => match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                app.menu = None;
            }
            KeyCode::Char(c) => {
                if let Some(t) = theme::THEMES.iter().find(|t| t.key.starts_with(c)) {
                    app.theme = t.name.to_string();
                    theme::set_theme(&app.theme);
                    match persist_config(app) {
                        Ok(()) => {
                            app.flash = Some((format!("✓ theme: {}", t.name), FlashKind::Success))
                        }
                        Err(e) => {
                            app.flash = Some((format!("✗ Save failed: {e}"), FlashKind::Error))
                        }
                    }
                    // Stay open so the user can eyeball other themes live.
                }
            }
            _ => {}
        },
    }
}

/// Persist the current preferences (herdr + theme) to disk.
fn persist_config(app: &SsmApp) -> anyhow::Result<()> {
    config::save(&config::SsmConfig {
        use_herdr: app.cfg.use_herdr,
        theme: app.theme.clone(),
        probe: app.probe_enabled,
        biometric_unlock: app.biometric,
        update_check: app.update_check,
        update_frequency: app.update_frequency,
        update_channel: app.update_channel,
        ssh_connect_timeout: app.cfg.ssh_connect_timeout,
        ssh_control_master: app.cfg.ssh_control_master,
        ssh_control_persist: app.cfg.ssh_control_persist,
        ssh_control_path: app.cfg.ssh_control_path.clone(),
    })
}

fn handle_list_key(app: &mut SsmApp, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let half_page = 10usize;
    let full_page = 20usize;

    match key.code {
        KeyCode::Char('q') => {
            app.should_quit = true;
        }
        KeyCode::Esc => {
            // Esc clears an active tag filter first; only quits when unfiltered.
            if app.tag_filter.is_some() {
                clear_tag_filter(app);
            } else {
                app.should_quit = true;
            }
        }
        KeyCode::Char('?') | KeyCode::Char('h') => {
            app.screen = SsmScreen::Help;
        }
        KeyCode::Char('T') => open_tag_pick(app),
        KeyCode::Char('j') | KeyCode::Down => {
            let n = app.take_count();
            app.move_down(n);
        }
        KeyCode::Char('k') | KeyCode::Up => {
            let n = app.take_count();
            app.move_up(n);
        }
        KeyCode::Char('g') => {
            if app.pending_g {
                app.idx = 0;
                app.pending_g = false;
                app.count_buf.clear();
            } else {
                app.pending_g = true;
            }
        }
        KeyCode::Char('G') => {
            app.idx = app.active_len().saturating_sub(1);
            app.pending_g = false;
            app.count_buf.clear();
        }
        KeyCode::Char('d') if ctrl => {
            app.move_down(half_page);
        }
        KeyCode::Char('u') if ctrl => {
            app.move_up(half_page);
        }
        KeyCode::Char('f') if ctrl => {
            app.move_down(full_page);
        }
        KeyCode::Char('b') if ctrl => {
            app.move_up(full_page);
        }
        KeyCode::Char('u') => {
            // reload
            if let Ok(s) = load_sessions() {
                app.sessions = s;
                app.last_mtime = sessions_mtime();
                app.rebuild_visible();
                app.clamp_idx();
                app.sync_probe_targets();
                app.flash = Some(("✓ Reloaded".to_string(), FlashKind::Success));
            }
        }
        KeyCode::Char(c) if c.is_ascii_digit() => {
            app.pending_g = false;
            app.count_buf.push(c);
        }
        KeyCode::Enter => {
            if let Some(s) = app.active_session(app.idx).cloned() {
                app.connect_target = Some(s);
            }
        }
        KeyCode::Char('a') => {
            app.form = FormState::new_add();
            app.screen = SsmScreen::Form;
            app.flash = None;
        }
        KeyCode::Char('e') => {
            if let Some(s) = app.active_session(app.idx).cloned() {
                let raw = app.visible[app.idx];
                app.form = FormState::from_session(&s, raw);
                app.screen = SsmScreen::Form;
                app.flash = None;
            }
        }
        KeyCode::Char(' ') => {
            app.menu = Some(WhichKey::Actions);
            app.flash = None;
        }
        KeyCode::Char('D') => request_delete(app),
        KeyCode::Char('y') => yank_selected(app),
        KeyCode::Char('/') => {
            app.screen = SsmScreen::Search;
            app.search_query = String::new();
            app.flash = None;
        }
        KeyCode::Char('s') => {
            app.menu = Some(WhichKey::Settings);
            app.flash = None;
        }
        KeyCode::Char('U') => {
            app.screen = SsmScreen::Update;
            app.flash = None;
            if app.update_info.is_none()
                && app.update_check_rx.is_none()
                && app.install_source == InstallSource::SelfManaged
            {
                app.update_error = None;
                app.update_check_rx = Some(update::spawn_check(0, app.update_channel));
            }
        }
        _ => {
            app.pending_g = false;
        }
    }
}

fn handle_form_key(app: &mut SsmApp, key: KeyEvent) {
    if app.form.focused {
        handle_form_edit_key(app, key);
    } else {
        handle_form_nav_key(app, key);
    }
}

/// Navigation mode: no field has focus, so j/k (and arrows/Tab) move the cursor
/// between fields. Enter drops into the selected field; Esc leaves the form.
fn handle_form_nav_key(app: &mut SsmApp, key: KeyEvent) {
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            app.screen = SsmScreen::List;
            app.flash = None;
        }
        KeyCode::Char('j') | KeyCode::Down | KeyCode::Tab => {
            app.form.cursor = (app.form.cursor + 1) % FIELD_COUNT;
        }
        KeyCode::Char('k') | KeyCode::Up | KeyCode::BackTab => {
            app.form.cursor = (app.form.cursor + FIELD_COUNT - 1) % FIELD_COUNT;
        }
        KeyCode::Enter | KeyCode::Char('i') => {
            app.form.focused = true;
        }
        // Save the whole form from anywhere in nav mode (no need to reach the last field).
        KeyCode::Char('S') => save_form(app),
        _ => {}
    }
}

/// Edit mode: the selected field captures text. Tab / Shift-Tab hop between fields
/// while still editing; Enter or Esc leaves the field back to navigation mode, where
/// `S` saves the whole form.
fn handle_form_edit_key(app: &mut SsmApp, key: KeyEvent) {
    match key.code {
        // Both leave the field and return to navigation mode; save is `S` from there.
        KeyCode::Enter | KeyCode::Esc => {
            app.form.focused = false;
        }
        // Tab / Shift-Tab move to the next / previous field without leaving edit mode.
        KeyCode::Tab => {
            app.form.cursor = (app.form.cursor + 1) % FIELD_COUNT;
        }
        KeyCode::BackTab => {
            app.form.cursor = (app.form.cursor + FIELD_COUNT - 1) % FIELD_COUNT;
        }
        KeyCode::Backspace => {
            app.form.fields[app.form.cursor].pop();
        }
        KeyCode::Char(c) => {
            app.form.fields[app.form.cursor].push(c);
        }
        _ => {}
    }
}

/// Validate the form and persist it. On success returns to the list; on any
/// failure sets a flash message and leaves the user in the form.
fn save_form(app: &mut SsmApp) {
    if let Some(err) = app.form.validate() {
        app.form.cursor = if err.starts_with("Name") {
            0
        } else if err.starts_with("Host") {
            1
        } else if err.starts_with("Port") {
            F_PORT
        } else if err.starts_with("Identity") {
            F_IDENTITY
        } else {
            app.form.cursor
        };
        app.form.focused = false;
        app.flash = Some((err, FlashKind::Error));
        return;
    }
    let Some(mut session) = app.form.to_session() else {
        return;
    };
    let mut next_sessions = app.sessions.clone();
    match app.form.mode {
        FormMode::Add => {
            if next_sessions.iter().any(|s| s.name == session.name) {
                app.form.cursor = 0;
                app.form.focused = false;
                app.flash = Some((
                    format!("Name '{}' already exists", session.name),
                    FlashKind::Error,
                ));
                return;
            }
            next_sessions.push(session);
        }
        FormMode::Edit => {
            if let Some(raw_idx) = app.form.edit_idx {
                if let Some(s) = next_sessions.get_mut(raw_idx) {
                    // Keep password if form left it empty (don't wipe stored password)
                    if session.password.is_empty() {
                        session.password = s.password.clone();
                    }
                    *s = session;
                }
            }
        }
    }
    if let Err(e) = save_sessions(&next_sessions) {
        app.flash = Some((format!("✗ Save failed: {e}"), FlashKind::Error));
    } else {
        app.sessions = next_sessions;
        app.last_mtime = sessions_mtime();
        app.rebuild_visible();
        app.clamp_idx();
        app.sync_probe_targets();
        app.screen = SsmScreen::List;
        app.flash = Some(("✓ Saved".to_string(), FlashKind::Success));
    }
}

fn handle_search_key(app: &mut SsmApp, key: KeyEvent) {
    match key.code {
        KeyCode::Esc => {
            // Cancel — restore full list
            app.filter_active = false;
            app.search_query = String::new();
            app.rebuild_visible();
            app.clamp_idx();
            app.screen = SsmScreen::List;
        }
        KeyCode::Enter => {
            // Apply filter and return to list
            app.filter_active = !app.search_query.is_empty();
            app.rebuild_visible();
            app.idx = 0;
            app.screen = SsmScreen::List;
        }
        KeyCode::Backspace => {
            app.search_query.pop();
            app.rebuild_visible();
            app.clamp_idx();
        }
        KeyCode::Char(c) => {
            app.search_query.push(c);
            app.rebuild_visible();
            app.clamp_idx();
        }
        _ => {}
    }
}

fn handle_help_key(app: &mut SsmApp, key: KeyEvent) {
    match key.code {
        KeyCode::Char('q') | KeyCode::Esc => {
            app.screen = SsmScreen::List;
        }
        _ => {}
    }
}

fn handle_update_key(app: &mut SsmApp, key: KeyEvent) {
    match key.code {
        // Don't let the user leave mid-download — the swap thread is still live.
        KeyCode::Char('q') | KeyCode::Esc if !app.update_applying => {
            app.screen = SsmScreen::List;
        }
        // Apply the pending update (self-managed installs only; no-op otherwise).
        KeyCode::Char('a')
            if app.update_info.is_some()
                && app.install_source == InstallSource::SelfManaged
                && !app.update_applying
                && !app.update_done =>
        {
            app.start_update_apply();
        }
        // Manual re-check, bypassing the throttle (frequency 0 == always due).
        KeyCode::Char('r')
            if !app.update_applying
                && app.update_check_rx.is_none()
                && app.install_source == InstallSource::SelfManaged =>
        {
            app.update_info = None;
            app.update_error = None;
            app.update_check_rx = Some(update::spawn_check(0, app.update_channel));
        }
        _ => {}
    }
}

fn handle_confirm_key(app: &mut SsmApp, key: KeyEvent) {
    match key.code {
        KeyCode::Char('y') => {
            if let Some(&raw_idx) = app.visible.get(app.idx) {
                let name = app.sessions[raw_idx].name.clone();
                let mut next_sessions = app.sessions.clone();
                next_sessions.remove(raw_idx);
                if let Err(e) = save_sessions(&next_sessions) {
                    app.flash = Some((format!("✗ Save failed: {e}"), FlashKind::Error));
                } else {
                    kr_delete(&name);
                    app.sessions = next_sessions;
                    app.last_mtime = sessions_mtime();
                    app.flash = Some((format!("✓ Deleted '{name}'"), FlashKind::Success));
                }
                app.rebuild_visible();
                app.clamp_idx();
                app.sync_probe_targets();
            }
            app.screen = SsmScreen::List;
        }
        KeyCode::Char('n') | KeyCode::Esc => {
            app.screen = SsmScreen::List;
            app.flash = None;
        }
        _ => {}
    }
}

fn handle_tag_pick_key(app: &mut SsmApp, key: KeyEvent) {
    let tags = app.all_tags();
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            app.screen = SsmScreen::List;
        }
        KeyCode::Char('c') => {
            clear_tag_filter(app);
            app.screen = SsmScreen::List;
        }
        KeyCode::Char('j') | KeyCode::Down => {
            if !tags.is_empty() {
                app.tag_idx = (app.tag_idx + 1).min(tags.len() - 1);
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.tag_idx = app.tag_idx.saturating_sub(1);
        }
        KeyCode::Enter => {
            if let Some(tag) = tags.get(app.tag_idx).cloned() {
                app.tag_filter = Some(tag);
                app.rebuild_visible();
                app.idx = 0;
                app.clamp_idx();
                app.screen = SsmScreen::List;
            }
        }
        _ => {}
    }
}

// ── list actions ──────────────────────────────────────────────────────────────

/// Open the delete confirmation for the selected session (no-op when the list is empty).
fn request_delete(app: &mut SsmApp) {
    if !app.sessions.is_empty() {
        app.screen = SsmScreen::ConfirmDelete;
    }
}

fn request_hosts_add(app: &mut SsmApp) {
    let Some(session) = app.active_session(app.idx) else {
        app.flash = Some(("Select a session first".to_string(), FlashKind::Info));
        return;
    };
    if session.host.parse::<std::net::IpAddr>().is_err() {
        app.flash = Some((
            "Host must be an IP address to add a hosts-file alias".to_string(),
            FlashKind::Error,
        ));
        return;
    }
    app.hosts_request = Some(HostsRequest::Add {
        address: session.host.clone(),
        alias: session.name.clone(),
    });
}

fn request_hosts_remove(app: &mut SsmApp) {
    let Some(session) = app.active_session(app.idx) else {
        app.flash = Some(("Select a session first".to_string(), FlashKind::Info));
        return;
    };
    app.hosts_request = Some(HostsRequest::Remove {
        alias: session.name.clone(),
    });
}

/// Open the tag-picker screen (no-op when no session has tags).
fn open_tag_pick(app: &mut SsmApp) {
    if app.all_tags().is_empty() {
        app.flash = Some((
            "No tags yet — add some when editing a session".to_string(),
            FlashKind::Info,
        ));
        return;
    }
    app.tag_idx = 0;
    app.screen = SsmScreen::TagPick;
}

/// Drop the active tag filter and rebuild the visible list.
fn clear_tag_filter(app: &mut SsmApp) {
    app.tag_filter = None;
    app.rebuild_visible();
    app.clamp_idx();
}

/// Import hosts from `~/.ssh/config`, merge new ones, and refresh the list.
fn import_ssh_config(app: &mut SsmApp) {
    let path = ssh_config::default_ssh_config_path();
    let imported = match ssh_config::parse_ssh_config(&path) {
        Ok(v) => v,
        Err(e) => {
            app.flash = Some((format!("✗ Import failed: {e}"), FlashKind::Error));
            return;
        }
    };
    if imported.is_empty() {
        app.flash = Some((
            "No importable hosts in ~/.ssh/config".to_string(),
            FlashKind::Info,
        ));
        return;
    }
    let added = ssh_config::merge_new(&mut app.sessions, imported);
    if added == 0 {
        app.flash = Some((
            "All ssh_config hosts already present".to_string(),
            FlashKind::Info,
        ));
        return;
    }
    match save_sessions(&app.sessions) {
        Ok(()) => {
            app.last_mtime = sessions_mtime();
            app.rebuild_visible();
            app.clamp_idx();
            app.sync_probe_targets();
            app.flash = Some((format!("✓ Imported {added} host(s)"), FlashKind::Success));
        }
        Err(e) => app.flash = Some((format!("✗ Save failed: {e}"), FlashKind::Error)),
    }
}

/// Copy the selected session's `user@host` to the clipboard, reporting via flash.
fn yank_selected(app: &mut SsmApp) {
    if let Some(s) = app.active_session(app.idx) {
        let text = format!("{}@{}", s.user, s.host);
        match yank(&text) {
            Ok(()) => {
                app.flash = Some((
                    format!("✓ Copied '{text}' to clipboard"),
                    FlashKind::Success,
                ))
            }
            Err(e) => app.flash = Some((format!("✗ {e}"), FlashKind::Error)),
        }
    }
}

// ── clipboard ─────────────────────────────────────────────────────────────────

fn yank(text: &str) -> anyhow::Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let candidates: &[(&str, &[&str])] = &[
        ("pbcopy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];

    for (cmd, args) in candidates {
        let Ok(mut child) = Command::new(cmd).args(*args).stdin(Stdio::piped()).spawn() else {
            continue;
        };
        if let Some(stdin) = child.stdin.as_mut() {
            stdin.write_all(text.as_bytes()).ok();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(_)) | Err(_) => break,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                Ok(None) => { let _ = child.kill(); let _ = child.wait(); break; }
            }
        }
    }
    anyhow::bail!("clipboard tool not found — install xclip or xsel")
}

// ── tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn make_app() -> SsmApp {
        SsmApp::new(config::SsmConfig {
            use_herdr: false,
            theme: "auto".to_string(),
            probe: false,
            biometric_unlock: false,
            update_check: false,
            update_frequency: 1440,
            update_channel: config::UpdateChannel::Stable,
            ssh_connect_timeout: 5,
            ssh_control_master: true,
            ssh_control_persist: 300,
            ssh_control_path: "~/.ssh/ssm-cm/%C".to_string(),
        })
    }

    fn update_info() -> UpdateInfo {
        UpdateInfo {
            latest: "1.1.0".into(),
            current: "1.0.0".into(),
            asset_url: "https://example.test/ssm.tar.gz".into(),
            sha_url: "https://example.test/ssm.tar.gz.sha256".into(),
            signature_url: "https://example.test/ssm.tar.gz.minisig".into(),
        }
    }

    #[test]
    fn update_notice_review_and_later_are_non_modal() {
        let mut app = make_app();
        app.update_info = Some(update_info());
        app.update_prompt_visible = true;
        handle_ssm_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
        );
        assert!(!app.update_prompt_visible);
        assert_eq!(app.screen, SsmScreen::List);
        assert!(app.should_quit);

        app.should_quit = false;
        app.update_prompt_visible = true;
        handle_ssm_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.update_prompt_visible);
        assert_eq!(app.screen, SsmScreen::List);

        app.update_prompt_visible = true;
        handle_ssm_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('U'), KeyModifiers::NONE),
        );
        assert!(!app.update_prompt_visible);
        assert_eq!(app.screen, SsmScreen::Update);
    }

    #[test]
    fn update_notice_does_not_capture_which_key_menu_input() {
        let mut app = make_app();
        app.menu = Some(WhichKey::Actions);
        app.update_prompt_visible = true;
        handle_ssm_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        );
        assert_eq!(app.menu, Some(WhichKey::Settings));
        assert!(app.update_prompt_visible);
    }

    #[test]
    fn hosts_menu_uses_session_name_and_ip_address() {
        let mut app = make_app();
        app.sessions = vec![Session {
            name: "prod-api".into(),
            host: "192.0.2.10".into(),
            ..Session::default()
        }];
        app.visible = vec![0];
        handle_which_key(
            &mut app,
            WhichKey::Actions,
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
        );
        assert!(matches!(
            app.hosts_request.as_ref(),
            Some(HostsRequest::Add { address, alias })
                if address == "192.0.2.10" && alias == "prod-api"
        ));
    }

    #[test]
    fn hosts_menu_requires_ip_address() {
        let mut app = make_app();
        app.sessions = vec![Session {
            name: "prod-api".into(),
            host: "prod-api.example.com".into(),
            ..Session::default()
        }];
        app.visible = vec![0];
        request_hosts_add(&mut app);
        assert!(app.hosts_request.is_none());
        assert!(app.flash.as_ref().unwrap().0.contains("IP address"));
    }

    #[test]
    fn form_rejects_empty_name() {
        let mut f = FormState::new_add();
        f.fields[1] = "host".to_string();
        f.fields[2] = "user".to_string();
        f.fields[3] = "22".to_string();
        assert!(f.validate().is_some());
    }

    #[test]
    fn form_rejects_bad_port() {
        let mut f = FormState::new_add();
        f.fields[0] = "myhost".to_string();
        f.fields[1] = "1.2.3.4".to_string();
        f.fields[2] = "alice".to_string();
        f.fields[3] = "notaport".to_string();
        assert!(f.validate().is_some());
    }

    #[test]
    fn form_accepts_valid_session() {
        let mut f = FormState::new_add();
        f.fields[0] = "prod".to_string();
        f.fields[1] = "10.0.0.1".to_string();
        f.fields[2] = "root".to_string();
        f.fields[3] = "22".to_string();
        assert!(f.validate().is_none());
        assert!(f.to_session().is_some());
    }

    #[test]
    fn form_allows_default_ssh_user() {
        let mut f = FormState::new_add();
        f.fields[0] = "host".to_string();
        f.fields[1] = "example.com".to_string();
        f.fields[3] = "22".to_string();
        assert!(f.validate().is_none());
        assert_eq!(f.to_session().unwrap().user, "");
    }

    #[test]
    fn search_filters_by_name() {
        let mut app = make_app();
        app.sessions = vec![
            Session {
                name: "prod-web".to_string(),
                host: "1.1.1.1".to_string(),
                user: "alice".to_string(),
                port: 22,
                ..Session::default()
            },
            Session {
                name: "staging".to_string(),
                host: "2.2.2.2".to_string(),
                user: "bob".to_string(),
                port: 22,
                ..Session::default()
            },
            Session {
                name: "dev-box".to_string(),
                host: "3.3.3.3".to_string(),
                user: "carol".to_string(),
                port: 22,
                ..Session::default()
            },
        ];
        app.search_query = "prod".to_string();
        app.filter_active = true;
        app.rebuild_visible();

        assert_eq!(app.active_len(), 1);
        assert_eq!(app.active_session(0).unwrap().name, "prod-web");
    }

    #[test]
    fn which_key_popup_renders_settings() {
        use ratatui::{backend::TestBackend, Terminal};

        let mut app = make_app();
        app.menu = Some(WhichKey::Settings);

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render_ssm(f, &app)).unwrap();

        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("settings"), "popup title missing");
        assert!(text.contains("herdr"), "herdr row missing");
        assert!(text.contains("theme"), "theme row missing");
    }

    #[test]
    fn search_filters_by_host() {
        let mut app = make_app();
        app.sessions = vec![
            Session {
                name: "a".to_string(),
                host: "alpha.example.com".to_string(),
                user: "u".to_string(),
                port: 22,
                ..Session::default()
            },
            Session {
                name: "b".to_string(),
                host: "beta.example.com".to_string(),
                user: "u".to_string(),
                port: 22,
                ..Session::default()
            },
        ];
        app.search_query = "alpha".to_string();
        app.filter_active = true;
        app.rebuild_visible();

        assert_eq!(app.active_len(), 1);
    }

    #[test]
    fn tag_filter_narrows_list() {
        let mut app = make_app();
        app.sessions = vec![
            Session {
                name: "web1".into(),
                host: "1".into(),
                user: "u".into(),
                port: 22,
                tags: vec!["web".into(), "prod".into()],
                ..Session::default()
            },
            Session {
                name: "db1".into(),
                host: "2".into(),
                user: "u".into(),
                port: 22,
                tags: vec!["db".into()],
                ..Session::default()
            },
            Session {
                name: "web2".into(),
                host: "3".into(),
                user: "u".into(),
                port: 22,
                tags: vec!["web".into()],
                ..Session::default()
            },
        ];
        app.tag_filter = Some("web".into());
        app.rebuild_visible();
        assert_eq!(app.active_len(), 2);
    }

    #[test]
    fn search_matches_tags() {
        let mut app = make_app();
        app.sessions = vec![
            Session {
                name: "alpha".into(),
                host: "1".into(),
                user: "u".into(),
                port: 22,
                tags: vec!["staging".into()],
                ..Session::default()
            },
            Session {
                name: "beta".into(),
                host: "2".into(),
                user: "u".into(),
                port: 22,
                tags: vec!["prod".into()],
                ..Session::default()
            },
        ];
        app.search_query = "staging".into();
        app.filter_active = true;
        app.rebuild_visible();
        assert_eq!(app.active_len(), 1);
        assert_eq!(app.active_session(0).unwrap().name, "alpha");
    }

    #[test]
    fn all_tags_are_sorted_and_unique() {
        let mut app = make_app();
        app.sessions = vec![
            Session {
                name: "a".into(),
                host: "1".into(),
                user: "u".into(),
                port: 22,
                tags: vec!["web".into(), "prod".into()],
                ..Session::default()
            },
            Session {
                name: "b".into(),
                host: "2".into(),
                user: "u".into(),
                port: 22,
                tags: vec!["prod".into(), "db".into()],
                ..Session::default()
            },
        ];
        assert_eq!(
            app.all_tags(),
            vec!["db".to_string(), "prod".to_string(), "web".to_string()]
        );
    }

    #[test]
    fn form_roundtrips_tags_and_jump() {
        let s = Session {
            name: "web".into(),
            host: "10.0.0.1".into(),
            user: "deploy".into(),
            port: 2222,
            tags: vec!["prod".into(), "web".into()],
            proxy_jump: Some("bastion".into()),
            identity_file: None,
            ssh_config_alias: None,
            password: String::new(),
        };
        let form = FormState::from_session(&s, 0);
        let back = form.to_session().unwrap();
        assert_eq!(back.tags, vec!["prod".to_string(), "web".to_string()]);
        assert_eq!(back.proxy_jump.as_deref(), Some("bastion"));
        assert_eq!(back.port, 2222);
    }

    #[test]
    fn form_roundtrips_identity_file() {
        let s = Session {
            name: "aws".into(),
            host: "ec2.example.com".into(),
            user: "ec2-user".into(),
            port: 22,
            tags: vec![],
            proxy_jump: None,
            identity_file: Some(std::path::PathBuf::from("/home/user/.ssh/id.pem")),
            ssh_config_alias: None,
            password: String::new(),
        };
        let form = FormState::from_session(&s, 0);
        let back = form.to_session().unwrap();
        assert_eq!(
            back.identity_file.as_deref(),
            Some(std::path::Path::new("/home/user/.ssh/id.pem"))
        );
    }

    #[test]
    fn parse_tags_splits_and_dedups() {
        assert_eq!(
            parse_tags("prod, web  prod"),
            vec!["prod".to_string(), "web".to_string()]
        );
        assert!(parse_tags("   ").is_empty());
    }
}
