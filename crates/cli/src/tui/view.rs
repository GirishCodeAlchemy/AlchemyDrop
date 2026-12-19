//! Drawing the screen. `render` is a pure function of the [`Model`].

use super::model::{Modal, Model};
use crate::{fmt, plain};
use alchemydrop_core::admin::{ServerMode, SessionInfo, StopReason};
use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Cell, Clear, Paragraph, Row, Table, TableState, Wrap},
    Frame,
};
use std::time::Duration;

const ACCENT: Color = Color::Cyan;
const DIM: Color = Color::DarkGray;

/// Key hints on the last line.
const KEYS: &str =
    " [q] stop  [c] copy URL  [k] kick  [p] password  [e] expiry  [r] QR  [b] dashboard  [u] window  [?] help";

/// Draws the whole screen.
pub fn render(frame: &mut Frame, m: &Model) {
    let area = frame.area();
    let qr: Vec<String> = if m.qr_fits(area.width, area.height) {
        m.status
            .as_ref()
            .map(|s| plain::qr_lines(s.summary.url.expose()))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    // HTTPS adds the fingerprint line and a (wrapping) help line.
    let tls_rows = if m.info.mode == ServerMode::Https {
        3
    } else {
        0
    };
    let header_rows = if qr.is_empty() {
        9 + tls_rows
    } else {
        u16::try_from(qr.len()).unwrap_or(30) + 2
    };
    let [header, receivers, transfers, footer] = Layout::vertical([
        Constraint::Length(header_rows.min(area.height.saturating_sub(4))),
        Constraint::Percentage(40),
        Constraint::Percentage(60),
        Constraint::Length(2),
    ])
    .areas(area);

    draw_header(frame, header, m, &qr);
    draw_receivers(frame, receivers, m);
    draw_transfers(frame, transfers, m);
    draw_footer(frame, footer, m);
    draw_modal(frame, area, m);
}

fn ended_text(reason: StopReason) -> &'static str {
    match reason {
        StopReason::User => "stopped",
        StopReason::Expired => "expired",
        StopReason::MaxDownloadsReached => "download limit reached",
        StopReason::Shutdown => "shutting down",
    }
}

fn label(t: &str) -> Span<'static> {
    Span::styled(format!("{t:<10}"), Style::new().fg(DIM))
}

fn header_lines(m: &Model) -> Vec<Line<'static>> {
    let mut lines: Vec<Line> = vec![Line::from(vec![
        label("Host"),
        Span::raw(m.info.host.clone()),
        Span::raw("   "),
        Span::styled("Interface ", Style::new().fg(DIM)),
        Span::raw(format!("{} ({})", m.info.iface, m.info.ip)),
    ])];
    if let Some(status) = &m.status {
        let s = &status.summary;
        lines.push(Line::from(vec![
            label("URL"),
            Span::styled(s.url.expose().to_string(), Style::new().fg(ACCENT).bold()),
        ]));
        lines.push(Line::from(vec![
            label("Mode"),
            Span::raw(match m.info.mode {
                ServerMode::Http => "HTTP (unencrypted on the LAN; use --tls for sensitive files)",
                ServerMode::Https => "HTTPS (TLS 1.3, self-signed certificate)",
            }),
        ]));
        if m.info.mode == ServerMode::Https {
            if let Some(fp) = &m.info.tls_fingerprint {
                lines.push(Line::from(vec![
                    label("Fingerprint"),
                    Span::styled(fp.clone(), Style::new().fg(ACCENT).bold()),
                    Span::styled("  (certificate SHA-256)", Style::new().fg(DIM)),
                ]));
            }
            lines.push(Line::from(Span::styled(
                crate::plain::TLS_HELP,
                Style::new().fg(DIM),
            )));
        }
        if let Some(reason) = m.ended {
            lines.push(Line::from(Span::styled(
                format!(
                    "This share has ended: {}. Press q to quit.",
                    ended_text(reason)
                ),
                Style::new().fg(Color::Red).bold(),
            )));
        } else {
            let expiry = s.expires_at.map_or_else(
                || "No expiry".to_string(),
                |at| {
                    let left = u64::try_from(at - m.now_ms).unwrap_or(0);
                    if left == 0 {
                        "Expiring now".to_string()
                    } else {
                        format!(
                            "Expires in {}",
                            fmt::span(Duration::from_millis(left.div_ceil(1000) * 1000))
                        )
                    }
                },
            );
            lines.push(Line::from(format!(
                "{expiry} · {} · Hidden files & symlinks excluded",
                if s.password_set {
                    "Password required"
                } else {
                    "No password (the link is the secret)"
                }
            )));
        }
        if let Some(max) = s.max_downloads {
            lines.push(Line::from(vec![
                label("Limit"),
                Span::raw(format!(
                    "{} of {max} downloads completed",
                    s.downloads_completed
                )),
            ]));
        }
    } else {
        lines.push(Line::from(
            "No share is running. Create one in the dashboard (press b).",
        ));
    }
    if let Some(url) = &m.dashboard_url {
        lines.push(Line::from(vec![
            label("Dashboard"),
            Span::raw(format!("{url}  (this computer only)")),
        ]));
    }
    lines
}

fn draw_header(frame: &mut Frame, area: Rect, m: &Model, qr: &[String]) {
    let items = m.status.as_ref().map_or(0, |s| s.summary.roots.len());
    let title = if m.status.is_some() {
        format!(
            " AlchemyDrop · sharing {items} item{} ",
            if items == 1 { "" } else { "s" }
        )
    } else {
        " AlchemyDrop · nothing shared yet ".to_string()
    };
    let rate = format!(" ▼ {} ", fmt::rate(m.aggregate_bps));
    let block = Block::bordered()
        .border_style(Style::new().fg(ACCENT))
        .title(Span::styled(title, Style::new().bold()))
        .title_top(Line::from(Span::styled(rate, Style::new().bold())).right_aligned());
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let (text_area, qr_area) = if qr.is_empty() {
        (inner, None)
    } else {
        let width = u16::try_from(qr.iter().map(|l| l.chars().count()).max().unwrap_or(0))
            .unwrap_or(60)
            .min(inner.width / 2);
        let [left, right] =
            Layout::horizontal([Constraint::Min(20), Constraint::Length(width + 1)]).areas(inner);
        (left, Some(right))
    };

    frame.render_widget(
        Paragraph::new(Text::from(header_lines(m))).wrap(Wrap { trim: false }),
        text_area,
    );

    if let Some(area) = qr_area {
        let lines: Vec<Line> = qr.iter().map(|l| Line::from(l.clone())).collect();
        frame.render_widget(
            Paragraph::new(Text::from(lines)).alignment(Alignment::Right),
            area,
        );
    }
}

fn session_row<'a>(m: &Model, s: &'a SessionInfo) -> Row<'a> {
    let since = u64::try_from(m.now_ms - s.connected_at).unwrap_or(0);
    let current = m
        .transfers()
        .iter()
        .find(|t| t.session == s.id)
        .map_or_else(|| "—".to_string(), |t| fmt::clip(&t.label, 40));
    Row::new(vec![
        Cell::from(s.ip.clone()),
        Cell::from(fmt::clip(&s.user_agent, 18)),
        Cell::from(fmt::span(Duration::from_millis(since))),
        Cell::from(current),
        Cell::from(if s.rate_bps > 0 {
            fmt::rate(s.rate_bps)
        } else {
            "—".to_string()
        }),
        Cell::from(fmt::bytes(s.bytes_sent)),
    ])
}

fn draw_receivers(frame: &mut Frame, area: Rect, m: &Model) {
    let sessions = m.sessions();
    let block = Block::bordered().title(format!(" Receivers ({}) ", sessions.len()));
    if sessions.is_empty() {
        let text = if m.ended.is_some() {
            "Nobody is connected."
        } else {
            "Waiting for receivers: open the URL above on another device."
        };
        frame.render_widget(
            Paragraph::new(text)
                .style(Style::new().fg(DIM))
                .block(block),
            area,
        );
        return;
    }
    let header = Row::new([
        "Address",
        "Client",
        "Connected",
        "Downloading",
        "Speed",
        "Total",
    ])
    .style(Style::new().add_modifier(Modifier::BOLD).fg(ACCENT));
    let rows: Vec<Row> = sessions.iter().map(|s| session_row(m, s)).collect();
    let table = Table::new(
        rows,
        [
            Constraint::Length(16),
            Constraint::Length(19),
            Constraint::Length(10),
            Constraint::Min(16),
            Constraint::Length(11),
            Constraint::Length(9),
        ],
    )
    .header(header)
    .block(block)
    .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
    .highlight_symbol("▶ ");
    let mut state = TableState::default().with_selected(Some(m.selected));
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_transfers(frame: &mut Frame, area: Rect, m: &Model) {
    let transfers = m.transfers();
    let block = Block::bordered().title(format!(" Transfers ({}) ", transfers.len()));
    if transfers.is_empty() {
        frame.render_widget(
            Paragraph::new("No downloads in progress.")
                .style(Style::new().fg(DIM))
                .block(block),
            area,
        );
        return;
    }
    let header = Row::new(["Receiver", "File", "Progress", "Done", "Speed", "ETA"])
        .style(Style::new().add_modifier(Modifier::BOLD).fg(ACCENT));
    let rows: Vec<Row> = transfers
        .iter()
        .map(|t| {
            let ip = m
                .sessions()
                .iter()
                .find(|s| s.id == t.session)
                .map_or("—", |s| s.ip.as_str());
            Row::new(vec![
                Cell::from(ip.to_string()),
                Cell::from(fmt::clip(&t.label, 40)),
                Cell::from(format!(
                    "{} {}",
                    fmt::bar(t.sent, t.total, 14),
                    fmt::percent(t.sent, t.total)
                ))
                .style(Style::new().fg(Color::Green)),
                Cell::from(match t.total {
                    Some(total) => format!("{} / {}", fmt::bytes(t.sent), fmt::bytes(total)),
                    None => fmt::bytes(t.sent),
                }),
                Cell::from(fmt::rate(t.rate_bps)),
                Cell::from(fmt::eta(t.sent, t.total, t.rate_bps)),
            ])
        })
        .collect();
    let table = Table::new(
        rows,
        [
            Constraint::Length(16),
            Constraint::Min(16),
            Constraint::Length(20),
            Constraint::Length(19),
            Constraint::Length(11),
            Constraint::Length(9),
        ],
    )
    .header(header)
    .block(block);
    frame.render_widget(table, area);
}

fn draw_footer(frame: &mut Frame, area: Rect, m: &Model) {
    let [message, keys] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    if let Some(text) = m.current_message() {
        frame.render_widget(
            Paragraph::new(format!(" {text}")).style(Style::new().fg(Color::Yellow)),
            message,
        );
    }
    frame.render_widget(
        Paragraph::new(KEYS).style(Style::new().fg(Color::Black).bg(Color::Gray)),
        keys,
    );
}

/// A rectangle `width` × `height` centred in `area` (clamped to it).
fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

fn draw_modal(frame: &mut Frame, area: Rect, m: &Model) {
    let (title, lines): (&str, Vec<Line>) = match &m.modal {
        Modal::None => return,
        Modal::ConfirmQuit => (
            " Stop sharing? ",
            vec![
                Line::from(format!(
                    "{} download(s) are in progress and will be cut.",
                    m.active_transfers()
                )),
                Line::from(""),
                Line::from("[y] stop sharing and quit    [n] keep sharing"),
            ],
        ),
        Modal::Password { text } => (
            " Share password ",
            vec![
                Line::from("New password (leave empty to remove it):"),
                Line::from(Span::styled(
                    format!("{}▏", "•".repeat(text.chars().count())),
                    Style::new().bold(),
                )),
                Line::from(""),
                Line::from("[Enter] continue    [Esc] cancel"),
            ],
        ),
        Modal::SignOut { .. } => (
            " Sign out current receivers? ",
            vec![
                Line::from("A new password applies to new sign-ins only."),
                Line::from("Sign out everyone who is connected now as well?"),
                Line::from(""),
                Line::from("[y] sign out    [n] keep them connected    [Esc] cancel"),
            ],
        ),
        Modal::Expiry { text, error } => (
            " Expiry ",
            vec![
                Line::from("Stop sharing after (30m, 2h, 1d) or `never`:"),
                Line::from(Span::styled(format!("{text}▏"), Style::new().bold())),
                Line::from(error.clone().map_or_else(
                    || Span::raw(""),
                    |e| Span::styled(e, Style::new().fg(Color::Red)),
                )),
                Line::from("[Enter] apply    [Esc] cancel"),
            ],
        ),
        Modal::Help => (
            " Keys ",
            vec![
                Line::from("q / Ctrl+C  stop sharing and quit"),
                Line::from("↑ ↓         choose a receiver"),
                Line::from("k           kick the chosen receiver"),
                Line::from("c           copy the URL (terminal clipboard, OSC 52)"),
                Line::from("p           set, change or remove the password"),
                Line::from("e           change the expiry"),
                Line::from("r           show or hide the QR code"),
                Line::from("b           open the browser dashboard"),
                Line::from("u           native window (restart with --ui)"),
                Line::from("Esc / ?     close this help"),
            ],
        ),
    };
    let height = u16::try_from(lines.len()).unwrap_or(10) + 2;
    let rect = centered(area, 66, height);
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(Text::from(lines)).block(
            Block::bordered()
                .title(title)
                .border_style(Style::new().fg(Color::Yellow)),
        ),
        rect,
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
pub(super) mod tests {
    use super::*;
    use alchemydrop_core::admin::{
        RootKind, RootSummary, ServerInfo, ShareLink, ShareStatus, ShareSummary, Totals,
        TransferInfo,
    };
    use ratatui::{backend::TestBackend, Terminal};

    fn info() -> ServerInfo {
        ServerInfo {
            host: "girish-mbp".into(),
            iface: "en0".into(),
            ip: "192.168.1.20".into(),
            port: 47800,
            mode: ServerMode::Http,
            tls_fingerprint: None,
            tls_fingerprint_full: None,
            tls_pin: None,
            version: "0.1.0".into(),
        }
    }

    fn session(id: &str, ip: &str, ua: &str, bytes: u64, rate: u64) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            share: "abc".into(),
            ip: ip.into(),
            user_agent: ua.into(),
            connected_at: 0,
            bytes_sent: bytes,
            rate_bps: rate,
            active_transfers: 1,
        }
    }

    /// The model of the documented screenshot: two receivers, three transfers.
    pub(in crate::tui) fn sample() -> Model {
        let mut m = Model::new(info());
        m.now_ms = 14 * 60_000 + 20_000;
        m.aggregate_bps = 107_000_000;
        m.dashboard_url = Some("http://127.0.0.1:47801/admin".into());
        m.set_status(ShareStatus {
            summary: ShareSummary {
                id: "abc".into(),
                label: None,
                roots: vec![
                    RootSummary {
                        alias: "Project Documents".into(),
                        path: "/Users/me/Project Documents".into(),
                        kind: RootKind::Dir,
                    },
                    RootSummary {
                        alias: "report.pdf".into(),
                        path: "/Users/me/report.pdf".into(),
                        kind: RootKind::File,
                    },
                ],
                url: ShareLink::new(
                    "http://192.168.1.20:47800/s/abcdEFGH#k=0123456789abcdefghijkl".into(),
                ),
                created_at: 0,
                expires_at: Some(2 * 3_600_000),
                password_set: true,
                max_downloads: Some(5),
                downloads_completed: 2,
                receivers: 2,
                active_transfers: 3,
                bytes_sent: 1_290_000_000,
            },
            sessions: vec![
                session(
                    "s1",
                    "192.168.1.34",
                    "Chrome/macOS",
                    1_200_000_000,
                    85_000_000,
                ),
                session("s2", "192.168.1.51", "Safari/iOS", 90_000_000, 22_000_000),
            ],
            transfers: vec![
                TransferInfo {
                    id: 1,
                    session: "s1".into(),
                    kind: "zip".into(),
                    label: "Project Documents.zip".into(),
                    sent: 680_000_000,
                    total: Some(1_000_000_000),
                    rate_bps: 85_000_000,
                },
                TransferInfo {
                    id: 2,
                    session: "s2".into(),
                    kind: "file".into(),
                    label: "report.pdf".into(),
                    sent: 9_000_000,
                    total: Some(36_000_000),
                    rate_bps: 14_000_000,
                },
                TransferInfo {
                    id: 3,
                    session: "s2".into(),
                    kind: "file".into(),
                    label: "notes.txt".into(),
                    sent: 100,
                    total: None,
                    rate_bps: 8_000_000,
                },
            ],
            totals: Totals {
                receivers: 2,
                active_transfers: 3,
                downloads_completed: 2,
                bytes_sent: 0,
                rate_bps: 107_000_000,
            },
            qr_svg: String::new(),
        });
        m
    }

    /// Renders `m` on a `cols` × `rows` test terminal as plain text lines.
    pub(in crate::tui) fn draw(m: &Model, cols: u16, rows: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        terminal.draw(|f| render(f, m)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..rows {
            let line: String = (0..cols).map(|x| buffer[(x, y)].symbol()).collect();
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }

    #[test]
    fn small_terminal_shows_the_essentials_without_a_qr() {
        let text = draw(&sample(), 110, 30);
        for needle in [
            "sharing 2 items",
            "http://192.168.1.20:47800/s/abcdEFGH#k=",
            "Expires in 1h 45m",
            "Password required",
            "2 of 5 downloads completed",
            "Receivers (2)",
            "192.168.1.34",
            "Safari/iOS",
            "Transfers (3)",
            "Project Documents.zip",
            "68%",
            "107 MB/s",
            "[q] stop",
        ] {
            assert!(text.contains(needle), "missing `{needle}` in:\n{text}");
        }
        assert!(
            !text.contains('▀') && !text.contains('▄'),
            "no QR on a small terminal"
        );
    }

    #[test]
    fn https_mode_shows_the_fingerprint_and_how_receivers_verify_it() {
        let mut m = sample();
        m.info.mode = ServerMode::Https;
        m.info.tls_fingerprint = Some("A1B2-C3D4-E5F6-0718".into());
        let text = draw(&m, 110, 34);
        for needle in [
            "HTTPS (TLS 1.3, self-signed certificate)",
            "Fingerprint",
            "A1B2-C3D4-E5F6-0718",
            "How receivers verify this",
            "Receivers (2)",
            "[q] stop",
        ] {
            assert!(text.contains(needle), "missing `{needle}` in:\n{text}");
        }
        // The plain-HTTP screen has neither.
        let http = draw(&sample(), 110, 34);
        assert!(!http.contains("Fingerprint") && !http.contains("How receivers verify"));
    }

    #[test]
    fn large_terminal_adds_the_qr_and_it_can_be_hidden() {
        let mut m = sample();
        let with = draw(&m, 120, 44);
        assert!(
            with.contains('▀') || with.contains('▄'),
            "QR missing:\n{with}"
        );
        m.show_qr = false;
        let without = draw(&m, 120, 44);
        assert!(!without.contains('▀') && !without.contains('▄'));
    }

    #[test]
    fn modals_and_ended_state_render() {
        let mut m = sample();
        m.modal = Modal::ConfirmQuit;
        assert!(draw(&m, 110, 30).contains("Stop sharing?"));
        m.modal = Modal::Password {
            text: "secret".into(),
        };
        let text = draw(&m, 110, 30);
        assert!(text.contains("••••••"), "{text}");
        assert!(!text.contains("secret"), "password must be masked");
        m.modal = Modal::None;
        m.ended = Some(StopReason::MaxDownloadsReached);
        m.apply(&alchemydrop_core::admin::AdminEvent::ShareStopped {
            id: "abc".into(),
            reason: StopReason::MaxDownloadsReached,
        });
        let text = draw(&m, 110, 30);
        assert!(text.contains("download limit reached"), "{text}");
        assert!(text.contains("Nobody is connected."));
    }

    /// The frame for the fixed sample is committed as `docs/screenshots/m4-tui.txt`
    /// (run with `UPDATE_SNAPSHOT=1` to rewrite it after an intended change).
    #[test]
    fn frame_matches_the_committed_snapshot() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/screenshots/m4-tui.txt");
        let frame = draw(&sample(), 120, 44);
        if std::env::var_os("UPDATE_SNAPSHOT").is_some() {
            std::fs::write(&path, &frame).unwrap();
        }
        let expected = std::fs::read_to_string(&path).unwrap_or_default();
        assert_eq!(
            frame, expected,
            "TUI frame changed; rerun with UPDATE_SNAPSHOT=1 if intended"
        );
    }
}
