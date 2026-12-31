//! The terminal UI. It talks to the sender only through [`AdminService`]
//! (AGENTS.md §2.7): everything it can do (kick, change the password or the
//! expiry, stop) is also what the browser dashboard does.

mod model;
mod view;

use crate::{error::CliError, share::Running};
use alchemydrop_core::{
    admin::{AdminEvent, AdminService, SessionId, ShareId, ShareSettingsPatch},
    redact::Redacted,
    util,
};
use base64::Engine as _;
use model::{parse_expiry, Modal, Model};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::{
    io::{self, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, SystemTime},
};
use tokio::{sync::broadcast::error::RecvError, sync::mpsc, time::MissedTickBehavior};
use tokio_util::sync::CancellationToken;

/// How often the share is re-read from the control API (the events keep the
/// screen live in between).
const REFRESH: Duration = Duration::from_millis(250);
/// Redraw interval while something changed.
const DRAW: Duration = Duration::from_millis(50);

/// Something the user asked for that needs the control API.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    /// Leave the program (stops sharing).
    Quit,
    /// End one receiver's session.
    Kick(String),
    /// Put the share link on the clipboard (OSC 52).
    CopyUrl,
    /// Change the password; `None` removes it.
    SetPassword {
        password: Option<String>,
        sign_out: bool,
    },
    /// Change the expiry; `None` removes it.
    SetExpiry(Option<Duration>),
    /// Open the browser dashboard.
    OpenDashboard,
}

/// Applies one key press to the model; returns the action it asks for.
fn handle_key(m: &mut Model, key: KeyEvent) -> Option<Action> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    let ctrl_c = key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c');
    if ctrl_c {
        return Some(Action::Quit);
    }
    match std::mem::take(&mut m.modal) {
        Modal::None => handle_command(m, key.code),
        Modal::ConfirmQuit => match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => Some(Action::Quit),
            KeyCode::Char('n' | 'N') | KeyCode::Esc => None,
            _ => {
                m.modal = Modal::ConfirmQuit;
                None
            }
        },
        Modal::Password { mut text } => match key.code {
            KeyCode::Esc => None,
            KeyCode::Enter => {
                if m.sessions().is_empty() {
                    Some(Action::SetPassword {
                        password: (!text.is_empty()).then_some(text),
                        sign_out: false,
                    })
                } else {
                    m.modal = Modal::SignOut { password: text };
                    None
                }
            }
            KeyCode::Backspace => {
                text.pop();
                m.modal = Modal::Password { text };
                None
            }
            KeyCode::Char(c) => {
                text.push(c);
                m.modal = Modal::Password { text };
                None
            }
            _ => {
                m.modal = Modal::Password { text };
                None
            }
        },
        Modal::SignOut { password } => match key.code {
            KeyCode::Char('y' | 'Y') => Some(Action::SetPassword {
                password: (!password.is_empty()).then_some(password),
                sign_out: true,
            }),
            KeyCode::Char('n' | 'N') => Some(Action::SetPassword {
                password: (!password.is_empty()).then_some(password),
                sign_out: false,
            }),
            KeyCode::Esc => None,
            _ => {
                m.modal = Modal::SignOut { password };
                None
            }
        },
        Modal::Expiry { mut text, .. } => match key.code {
            KeyCode::Esc => None,
            KeyCode::Enter => match parse_expiry(&text) {
                Ok(expiry) => Some(Action::SetExpiry(expiry)),
                Err(error) => {
                    m.modal = Modal::Expiry {
                        text,
                        error: Some(error),
                    };
                    None
                }
            },
            KeyCode::Backspace => {
                text.pop();
                m.modal = Modal::Expiry { text, error: None };
                None
            }
            KeyCode::Char(c) => {
                text.push(c);
                m.modal = Modal::Expiry { text, error: None };
                None
            }
            _ => {
                m.modal = Modal::Expiry { text, error: None };
                None
            }
        },
        Modal::Help => {
            if !matches!(key.code, KeyCode::Esc | KeyCode::Char('?' | 'q')) {
                m.modal = Modal::Help;
            }
            None
        }
    }
}

fn handle_command(m: &mut Model, code: KeyCode) -> Option<Action> {
    match code {
        KeyCode::Char('q') => {
            if m.ended.is_some() || m.active_transfers() == 0 {
                return Some(Action::Quit);
            }
            m.modal = Modal::ConfirmQuit;
            None
        }
        KeyCode::Up => {
            m.move_selection(-1);
            None
        }
        KeyCode::Down => {
            m.move_selection(1);
            None
        }
        KeyCode::Char('k') => {
            if let Some(s) = m.selected_session() {
                return Some(Action::Kick(s.id.clone()));
            }
            m.say("No receiver is selected.");
            None
        }
        KeyCode::Char('c') => Some(Action::CopyUrl),
        KeyCode::Char('p') if m.ended.is_none() && m.status.is_some() => {
            m.modal = Modal::Password {
                text: String::new(),
            };
            None
        }
        KeyCode::Char('e') if m.ended.is_none() && m.status.is_some() => {
            m.modal = Modal::Expiry {
                text: String::new(),
                error: None,
            };
            None
        }
        KeyCode::Char('r') => {
            m.show_qr = !m.show_qr;
            None
        }
        KeyCode::Char('b') => Some(Action::OpenDashboard),
        KeyCode::Char('u') => {
            // The window needs the main thread, so it cannot be opened from here.
            m.say("The native window cannot be opened from the terminal UI: restart with --ui.");
            None
        }
        KeyCode::Char('?') => {
            m.modal = Modal::Help;
            None
        }
        _ => None,
    }
}

/// Puts the terminal back as it was, also on early return and on panic.
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<(Self, ratatui::DefaultTerminal)> {
        // `try_init` also installs a panic hook that restores the terminal.
        let terminal = ratatui::try_init()?;
        Ok((Self, terminal))
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        ratatui::restore();
    }
}

/// Input read on a helper thread (reading a terminal blocks).
enum Input {
    Key(KeyEvent),
    Redraw,
}

fn spawn_input_thread(tx: mpsc::UnboundedSender<Input>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("alchemydrop-keys".into())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match event::poll(Duration::from_millis(100)) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(_) => return,
                }
                let input = match event::read() {
                    Ok(Event::Key(k)) => Input::Key(k),
                    Ok(Event::Resize(..)) => Input::Redraw,
                    Ok(_) => continue,
                    Err(_) => return,
                };
                if tx.send(input).is_err() {
                    return;
                }
            }
        })
        .ok();
}

/// Copies `text` through the terminal (OSC 52), which also works over SSH.
fn copy_to_clipboard(text: &str) {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = io::stdout();
    let _ = write!(out, "\x1b]52;c;{encoded}\x07");
    let _ = out.flush();
}

/// Runs one action against the control API; the text goes to the status line.
async fn perform(
    action: Action,
    admin: &AdminService,
    running: &Running,
    id: Option<&ShareId>,
    m: &mut Model,
) {
    let message = match action {
        Action::Quit => return,
        Action::Kick(sid) => match admin.kick_session(&SessionId::new(sid)).await {
            Ok(()) => "Receiver removed.".to_string(),
            Err(e) => format!("Could not remove the receiver: {e}"),
        },
        Action::CopyUrl => match &m.status {
            Some(_) if !crate::term::osc52_likely(cfg!(windows), &crate::term::process_env) => {
                // The legacy Windows console ignores OSC 52; say so instead of
                // pretending the copy worked.
                "This console cannot copy for you: select the URL above with the mouse and copy it, or use Windows Terminal.".to_string()
            }
            Some(status) => {
                copy_to_clipboard(status.summary.url.expose());
                "Copied the URL (needs a terminal that supports OSC 52).".to_string()
            }
            None => "Nothing to copy yet.".to_string(),
        },
        Action::SetPassword { password, sign_out } => {
            let patch = ShareSettingsPatch {
                password: Some(password.clone().map(Redacted::new)),
                sign_out_receivers: sign_out,
                ..ShareSettingsPatch::default()
            };
            update(admin, id, patch, m).await.map_or_else(
                |e| format!("Could not change the password: {e}"),
                |()| match (password.is_some(), sign_out) {
                    (true, true) => "Password set; receivers were signed out.".to_string(),
                    (true, false) => "Password set for new sign-ins.".to_string(),
                    (false, _) => "Password removed.".to_string(),
                },
            )
        }
        Action::SetExpiry(expiry) => {
            let patch = ShareSettingsPatch {
                expires_in: Some(expiry),
                ..ShareSettingsPatch::default()
            };
            update(admin, id, patch, m).await.map_or_else(
                |e| format!("Could not change the expiry: {e}"),
                |()| match expiry {
                    Some(_) => "Expiry updated.".to_string(),
                    None => "The share no longer expires.".to_string(),
                },
            )
        }
        Action::OpenDashboard => {
            let dashboard = running.dashboard();
            match dashboard.open().await {
                Ok(message) => {
                    if let Ok(url) = dashboard.url().await {
                        m.dashboard_url = Some(url);
                    }
                    message
                }
                Err(e) => format!("Could not start the dashboard: {e}"),
            }
        }
    };
    m.say(message);
}

async fn update(
    admin: &AdminService,
    id: Option<&ShareId>,
    patch: ShareSettingsPatch,
    m: &mut Model,
) -> Result<(), String> {
    let id = id.ok_or_else(|| "no share is running".to_string())?;
    let status = admin
        .update_share(id, patch)
        .await
        .map_err(|e| e.to_string())?;
    m.set_status(status);
    Ok(())
}

/// Shows the terminal UI until the user quits (or `shutdown` is cancelled).
/// The caller then drains the servers.
pub async fn run(
    running: &Running,
    shutdown: &CancellationToken,
    startup_message: Option<String>,
) -> Result<(), CliError> {
    let admin = running.admin().clone();
    let id = running.share_id().cloned();
    let mut model = Model::new(admin.server_info());
    model.dashboard_url = running.dashboard_url().map(str::to_string);
    if let Some(message) = startup_message {
        model.say(message);
    }
    if let Some(status) = id.as_ref().and_then(|id| admin.share_status(id).ok()) {
        model.set_status(status);
    }

    let mut events = admin.subscribe();
    let (guard, mut terminal) = TerminalGuard::enter().map_err(|e| {
        CliError::Runtime(anyhow::Error::new(e).context("starting the terminal UI"))
    })?;
    let stop_keys = Arc::new(AtomicBool::new(false));
    let (tx, mut keys) = mpsc::unbounded_channel();
    spawn_input_thread(tx, Arc::clone(&stop_keys));

    let mut refresh = tokio::time::interval(REFRESH);
    let mut draw = tokio::time::interval(DRAW);
    for t in [&mut refresh, &mut draw] {
        t.set_missed_tick_behavior(MissedTickBehavior::Delay);
    }
    let mut dirty = true;

    let outcome = loop {
        tokio::select! {
            () = shutdown.cancelled() => break Ok(()),
            _ = draw.tick() => {
                if dirty {
                    model.now_ms = util::unix_ms(SystemTime::now());
                    if let Err(e) = terminal.draw(|f| view::render(f, &model)) {
                        break Err(CliError::Runtime(anyhow::Error::new(e).context("drawing the terminal UI")));
                    }
                    dirty = false;
                }
            }
            _ = refresh.tick() => {
                if model.ended.is_none() {
                    if let Some(status) = id.as_ref().and_then(|id| admin.share_status(id).ok()) {
                        model.set_status(status);
                    }
                }
                dirty = true;
            }
            received = events.recv() => {
                match received {
                    Ok(AdminEvent::Resync) | Err(RecvError::Lagged(_)) => {
                        if model.ended.is_none() {
                            if let Some(status) = id.as_ref().and_then(|id| admin.share_status(id).ok()) {
                                model.set_status(status);
                            }
                        }
                    }
                    Ok(event) => model.apply(&event),
                    Err(RecvError::Closed) => break Ok(()),
                }
                dirty = true;
            }
            input = keys.recv() => {
                match input {
                    Some(Input::Key(key)) => {
                        if let Some(action) = handle_key(&mut model, key) {
                            if action == Action::Quit {
                                break Ok(());
                            }
                            perform(action, &admin, running, id.as_ref(), &mut model).await;
                        }
                    }
                    Some(Input::Redraw) => {}
                    None => break Ok(()),
                }
                dirty = true;
            }
        }
    };

    stop_keys.store(true, Ordering::Relaxed);
    drop(guard);
    outcome
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn model() -> Model {
        view::tests::sample()
    }

    fn press(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn type_text(m: &mut Model, text: &str) {
        for c in text.chars() {
            assert_eq!(handle_key(m, press(KeyCode::Char(c))), None);
        }
    }

    #[test]
    fn q_quits_at_once_when_idle_and_asks_when_downloads_run() {
        let mut m = model();
        assert_eq!(handle_key(&mut m, press(KeyCode::Char('q'))), None);
        assert_eq!(m.modal, Modal::ConfirmQuit, "3 transfers are running");
        assert_eq!(handle_key(&mut m, press(KeyCode::Char('n'))), None);
        assert_eq!(m.modal, Modal::None);
        assert_eq!(handle_key(&mut m, press(KeyCode::Char('q'))), None);
        assert_eq!(
            handle_key(&mut m, press(KeyCode::Char('y'))),
            Some(Action::Quit)
        );

        m.status.as_mut().unwrap().transfers.clear();
        assert_eq!(
            handle_key(&mut m, press(KeyCode::Char('q'))),
            Some(Action::Quit)
        );
    }

    #[test]
    fn ctrl_c_always_quits() {
        let mut m = model();
        let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(handle_key(&mut m, key), Some(Action::Quit));
    }

    #[test]
    fn kick_targets_the_highlighted_receiver() {
        let mut m = model();
        assert_eq!(
            handle_key(&mut m, press(KeyCode::Char('k'))),
            Some(Action::Kick("s1".into()))
        );
        handle_key(&mut m, press(KeyCode::Down));
        assert_eq!(
            handle_key(&mut m, press(KeyCode::Char('k'))),
            Some(Action::Kick("s2".into()))
        );
        m.status.as_mut().unwrap().sessions.clear();
        m.selected = 0;
        assert_eq!(handle_key(&mut m, press(KeyCode::Char('k'))), None);
        assert!(m.current_message().is_some());
    }

    #[test]
    fn password_dialog_masks_asks_about_sign_out_and_can_remove() {
        let mut m = model();
        handle_key(&mut m, press(KeyCode::Char('p')));
        type_text(&mut m, "hunter2");
        handle_key(&mut m, press(KeyCode::Backspace));
        assert_eq!(handle_key(&mut m, press(KeyCode::Enter)), None);
        assert_eq!(
            m.modal,
            Modal::SignOut {
                password: "hunter".into()
            }
        );
        assert_eq!(
            handle_key(&mut m, press(KeyCode::Char('y'))),
            Some(Action::SetPassword {
                password: Some("hunter".into()),
                sign_out: true
            })
        );

        // Nobody connected: no question, and an empty password removes it.
        let mut m = model();
        m.status.as_mut().unwrap().sessions.clear();
        handle_key(&mut m, press(KeyCode::Char('p')));
        assert_eq!(
            handle_key(&mut m, press(KeyCode::Enter)),
            Some(Action::SetPassword {
                password: None,
                sign_out: false
            })
        );
    }

    #[test]
    fn expiry_dialog_validates_before_applying() {
        let mut m = model();
        handle_key(&mut m, press(KeyCode::Char('e')));
        type_text(&mut m, "soon");
        assert_eq!(handle_key(&mut m, press(KeyCode::Enter)), None);
        assert!(matches!(&m.modal, Modal::Expiry { error: Some(_), .. }));
        for _ in 0..4 {
            handle_key(&mut m, press(KeyCode::Backspace));
        }
        type_text(&mut m, "2h");
        assert_eq!(
            handle_key(&mut m, press(KeyCode::Enter)),
            Some(Action::SetExpiry(Some(Duration::from_hours(2))))
        );
        assert_eq!(m.modal, Modal::None);
    }

    #[test]
    fn toggles_help_and_dashboard_keys() {
        let mut m = model();
        handle_key(&mut m, press(KeyCode::Char('r')));
        assert!(!m.show_qr);
        handle_key(&mut m, press(KeyCode::Char('?')));
        assert_eq!(m.modal, Modal::Help);
        handle_key(&mut m, press(KeyCode::Esc));
        assert_eq!(m.modal, Modal::None);
        assert_eq!(
            handle_key(&mut m, press(KeyCode::Char('b'))),
            Some(Action::OpenDashboard)
        );
        assert_eq!(
            handle_key(&mut m, press(KeyCode::Char('c'))),
            Some(Action::CopyUrl)
        );
    }

    #[test]
    fn an_ended_share_ignores_edit_keys_but_quits() {
        let mut m = model();
        m.ended = Some(alchemydrop_core::admin::StopReason::Expired);
        handle_key(&mut m, press(KeyCode::Char('p')));
        assert_eq!(m.modal, Modal::None);
        assert_eq!(
            handle_key(&mut m, press(KeyCode::Char('q'))),
            Some(Action::Quit)
        );
    }
}
