//! Spotlight: a type-first palette. Opens with the cursor in a search box; with
//! nothing typed it lists who needs you, then where you were recently, then
//! everything else. Typing fuzzy-filters every pane by its title.

use crate::model::{Deck, Pane};
use crate::state::{attention_queue, FocusTarget, Loc, Outcome};
use crate::theme::{Look, Palette, Status};
use crate::ui::{attention_summary, scroll_offset, truncate};
use crossterm::event::{KeyCode, KeyModifiers};
use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Paragraph},
    Frame,
};

/// One row: a pane, plus which characters of its title matched the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub loc: Loc,
    pub marks: Vec<usize>,
}

pub struct Section {
    pub name: String,
    pub hits: Vec<Hit>,
}

pub struct Spotlight {
    pub query: String,
    pub sel: usize,
    /// Most-recent-first pane ids, from `recent.json`.
    pub recent: Vec<String>,
}

fn lower(s: &str) -> Vec<char> {
    s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
}

/// Case-insensitive subsequence match. Returns the matched character positions
/// and a score (lower is better): the tightest run wins, then the earliest one.
pub fn fuzzy(hay: &str, query: &str) -> Option<(Vec<usize>, usize)> {
    let h = lower(hay);
    let q = lower(query.trim());
    if q.is_empty() {
        return Some((Vec::new(), 0));
    }
    let mut best: Option<(Vec<usize>, usize)> = None;
    // Try every place the first letter appears, match greedily from there, and keep
    // the tightest result — so "sync" lands on "sync", not on the S of "SCIM".
    for start in (0..h.len()).filter(|&i| h[i] == q[0]) {
        let mut marks = vec![start];
        let mut i = start + 1;
        for &qc in &q[1..] {
            while i < h.len() && h[i] != qc {
                i += 1;
            }
            if i == h.len() {
                break;
            }
            marks.push(i);
            i += 1;
        }
        if marks.len() < q.len() {
            break; // later starts can only find fewer letters
        }
        let gaps = marks[marks.len() - 1] - marks[0] + 1 - q.len();
        let score = gaps * 4 + marks[0];
        if best.as_ref().is_none_or(|(_, b)| score < *b) {
            best = Some((marks, score));
        }
    }
    best
}

fn pane<'a>(deck: &'a Deck, loc: &Loc) -> &'a Pane {
    &deck.workspaces[loc.wi].tabs[loc.ti].panes[loc.pi]
}

fn all_locs(deck: &Deck) -> Vec<Loc> {
    let mut v = Vec::new();
    for (wi, w) in deck.workspaces.iter().enumerate() {
        for (ti, t) in w.tabs.iter().enumerate() {
            for pi in 0..t.panes.len() {
                v.push(Loc { wi, ti, pi });
            }
        }
    }
    v
}

fn plain(loc: Loc) -> Hit {
    Hit { loc, marks: Vec::new() }
}

/// What the list shows for `query`. Empty sections are left out, except that a
/// query with no hits returns one empty "NO MATCHES" section so the UI can say so.
pub fn sections(deck: &Deck, query: &str, recent: &[String]) -> Vec<Section> {
    let locs = all_locs(deck);
    if query.trim().is_empty() {
        // You're already looking at the pane you came from, so it never "needs you".
        let needs: Vec<Loc> = attention_queue(deck)
            .into_iter()
            .filter(|l| !pane(deck, l).is_current)
            .collect();
        let mut shown: Vec<Loc> = needs.clone();
        let mut recent_hits = Vec::new();
        for id in recent {
            let Some(&loc) = locs.iter().find(|l| &pane(deck, l).id == id) else { continue };
            if pane(deck, &loc).is_current || shown.contains(&loc) {
                continue;
            }
            shown.push(loc);
            recent_hits.push(plain(loc));
            if recent_hits.len() == 5 {
                break;
            }
        }
        let rest = locs
            .iter()
            .filter(|l| !shown.contains(l) && !pane(deck, l).is_current)
            .map(|&l| plain(l))
            .collect();
        return [
            ("NEEDS YOU", needs.into_iter().map(plain).collect()),
            ("RECENT", recent_hits),
            ("OTHER PANES", rest),
        ]
        .into_iter()
        .filter(|(_, h): &(&str, Vec<Hit>)| !h.is_empty())
        .map(|(n, hits)| Section { name: n.to_string(), hits })
        .collect();
    }

    // Title matches first (ranked by fuzzy score); then panes whose workspace,
    // agent, label or folder contains the query. Ties go to the worst status.
    let q = query.trim().to_lowercase();
    let mut scored: Vec<(usize, u8, Hit)> = Vec::new();
    for loc in locs {
        let p = pane(deck, &loc);
        if let Some((marks, score)) = fuzzy(&p.title, &q) {
            scored.push((score, p.status.rank(), Hit { loc, marks }));
            continue;
        }
        let ws = &deck.workspaces[loc.wi];
        let other = format!(
            "{} {} {} {}",
            ws.label,
            p.label,
            p.agent.as_deref().unwrap_or(""),
            p.cwd.as_deref().unwrap_or("")
        )
        .to_lowercase();
        if other.contains(&q) {
            scored.push((usize::MAX, p.status.rank(), plain(loc)));
        }
    }
    scored.sort_by_key(|(score, rank, _)| (*score, *rank));
    let name = match scored.len() {
        0 => "NO MATCHES".to_string(),
        1 => "1 MATCH".to_string(),
        n => format!("{n} MATCHES"),
    };
    vec![Section { name, hits: scored.into_iter().map(|(_, _, h)| h).collect() }]
}

fn flat(secs: &[Section]) -> Vec<&Hit> {
    secs.iter().flat_map(|s| s.hits.iter()).collect()
}

impl Spotlight {
    pub fn new(recent: Vec<String>) -> Spotlight {
        Spotlight { query: String::new(), sel: 0, recent }
    }

    fn rows(&self, deck: &Deck) -> usize {
        flat(&sections(deck, &self.query, &self.recent)).len()
    }

    pub fn on_key(&mut self, deck: &Deck, code: KeyCode, mods: KeyModifiers) -> Outcome {
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        match code {
            KeyCode::Esc if !self.query.is_empty() => {
                self.query.clear();
                self.sel = 0;
            }
            KeyCode::Esc => return Outcome::Quit,
            KeyCode::Enter => {
                let secs = sections(deck, &self.query, &self.recent);
                if let Some(hit) = flat(&secs).get(self.sel) {
                    return Outcome::Focus(FocusTarget::Pane(pane(deck, &hit.loc).id.clone()));
                }
            }
            KeyCode::Down | KeyCode::Tab => self.step(deck, 1),
            KeyCode::Char('n' | 'j') if ctrl => self.step(deck, 1),
            KeyCode::Up | KeyCode::BackTab => self.step(deck, -1),
            KeyCode::Char('p' | 'k') if ctrl => self.step(deck, -1),
            KeyCode::Char('u') if ctrl => {
                self.query.clear();
                self.sel = 0;
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.sel = 0;
            }
            KeyCode::Char(c) if !ctrl => {
                self.query.push(c);
                self.sel = 0;
            }
            _ => {}
        }
        Outcome::Redraw
    }

    fn step(&mut self, deck: &Deck, delta: isize) {
        let n = self.rows(deck);
        if n == 0 {
            self.sel = 0;
        } else {
            self.sel = (self.sel as isize + delta).clamp(0, n as isize - 1) as usize;
        }
    }

    /// Keep the cursor on a real row after a live refresh.
    pub fn reconcile(&mut self, deck: &Deck) {
        self.sel = self.sel.min(self.rows(deck).saturating_sub(1));
    }
}

/// Lines for the list body, plus the line index of the selected row.
fn body_lines(deck: &Deck, sp: &Spotlight, width: usize, p: &Palette) -> (Vec<Line<'static>>, usize) {
    let secs = sections(deck, &sp.query, &sp.recent);
    let mut lines = Vec::new();
    let mut sel_line = 0;
    let mut i = 0;
    for sec in &secs {
        lines.push(Line::from(Span::styled(
            format!("  {}", sec.name),
            Style::default().fg(p.overlay0),
        )));
        if sec.hits.is_empty() {
            lines.push(Line::from(Span::styled(
                format!("  Nothing matches “{}”. Try a workspace, agent or folder.", sp.query.trim()),
                Style::default().fg(p.overlay0),
            )));
        }
        for hit in &sec.hits {
            if i == sp.sel {
                sel_line = lines.len();
            }
            lines.push(hit_line(deck, hit, i == sp.sel, width, p));
            i += 1;
        }
    }
    (lines, sel_line)
}

fn hit_line(deck: &Deck, hit: &Hit, selected: bool, width: usize, p: &Palette) -> Line<'static> {
    let ws = &deck.workspaces[hit.loc.wi];
    let tab = &ws.tabs[hit.loc.ti];
    let pane = &tab.panes[hit.loc.pi];
    let bg = if selected { Style::default().bg(p.surface0) } else { Style::default() };
    let path = format!("{} ▸ {}", truncate(&ws.label, 22), tab.label);
    let here = if pane.is_current { "here  " } else { "" };
    let fixed = 2 + 2 + 2 + here.chars().count() + path.chars().count() + 1;
    let title = truncate(&pane.title, width.saturating_sub(fixed).max(4));
    let used = fixed + title.chars().count();

    let base = if selected {
        Style::default().fg(p.text).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.subtext0)
    };
    let mark = Style::default().fg(p.accent).add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    let mut spans = vec![
        Span::styled(if selected { "▌ " } else { "  " }, bg.fg(p.accent)),
        Span::styled(format!("{} ", pane.status.glyph()), bg.fg(pane.status.color(p))),
    ];
    for (ci, ch) in title.chars().enumerate() {
        let st = if hit.marks.contains(&ci) && ch != '…' { mark } else { base };
        spans.push(Span::styled(ch.to_string(), st.patch(bg)));
    }
    spans.push(Span::styled(" ".repeat(width.saturating_sub(used) + 2), bg));
    if !here.is_empty() {
        spans.push(Span::styled(here, bg.fg(p.accent)));
    }
    spans.push(Span::styled(path, bg.fg(p.overlay0)));
    spans.push(Span::styled(" ", bg));
    Line::from(spans)
}

/// The palette sits in the upper third, like a launcher, and keeps one height
/// while you type so the box doesn't jump under your eyes.
fn panel_rect(area: Rect, deck: &Deck, sp: &Spotlight) -> Rect {
    let empty = sections(deck, "", &sp.recent);
    let rows = empty.iter().map(|s| 1 + s.hits.len()).sum::<usize>();
    let body = rows.clamp(4, 16) as u16;
    let h = (body + 6).min(area.height);
    let w = if area.width >= 56 { (area.width - 8).min(80) } else { area.width };
    let x = area.x + (area.width - w) / 2;
    let y = area.y + (area.height - h) / 3;
    Rect::new(x, y, w, h)
}

pub fn render(frame: &mut Frame, deck: &Deck, sp: &Spotlight, look: &Look) {
    let p = &look.palette;
    let area = frame.area();
    if area.width < 24 || area.height < 8 {
        frame.render_widget(
            Paragraph::new("deck: terminal too small").style(Style::default().fg(p.overlay0).bg(p.panel_bg)),
            area,
        );
        return;
    }
    let card = panel_rect(area, deck, sp);
    let band = |bg| if look.glass { Style::default() } else { Style::default().bg(bg) };
    let mut shell = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(p.surface1));
    if !look.glass {
        shell = shell.style(Style::default().bg(p.panel_bg));
    }
    let inner = shell.inner(card);
    frame.render_widget(shell, card);

    let v = Layout::vertical([
        Constraint::Length(1), // input
        Constraint::Length(1), // rule
        Constraint::Min(0),    // list
        Constraint::Length(1), // rule
        Constraint::Length(1), // footer
    ])
    .split(inner);
    let pad = |r: Rect| Rect::new(r.x + 1, r.y, r.width.saturating_sub(2), r.height);
    let rule = |frame: &mut Frame, y: u16| {
        frame.render_widget(
            Paragraph::new(format!("├{}┤", "─".repeat(card.width.saturating_sub(2) as usize)))
                .style(band(p.panel_bg).fg(p.surface1)),
            Rect::new(card.x, y, card.width, 1),
        );
    };

    // input line: prompt, query or placeholder, and the attention headline on the right
    let summary = attention_summary(deck);
    let urgent = deck
        .workspaces
        .iter()
        .flat_map(|w| w.tabs.iter())
        .flat_map(|t| t.panes.iter())
        .any(|x| x.status == Status::Blocked);
    let top = pad(v[0]);
    let cols = Layout::horizontal([
        Constraint::Min(0),
        Constraint::Length(summary.chars().count() as u16 + 1),
    ])
    .split(top);
    let mut input = vec![Span::styled(" › ", Style::default().fg(p.accent).add_modifier(Modifier::BOLD))];
    if sp.query.is_empty() {
        input.push(Span::styled("▏", Style::default().fg(p.accent)));
        input.push(Span::styled("jump to a pane…", Style::default().fg(p.overlay0)));
    } else {
        let room = (cols[0].width as usize).saturating_sub(5);
        let q: String = sp.query.chars().rev().take(room).collect::<Vec<_>>().into_iter().rev().collect();
        input.push(Span::styled(q, Style::default().fg(p.text)));
        input.push(Span::styled("▏", Style::default().fg(p.accent)));
    }
    frame.render_widget(Paragraph::new(Line::from(input)).style(band(p.surface0)), cols[0]);
    frame.render_widget(
        Paragraph::new(format!("{summary} "))
            .alignment(Alignment::Right)
            .style(band(p.surface0).fg(if urgent { p.red } else { p.overlay0 })),
        cols[1],
    );
    rule(frame, v[1].y);

    let list = pad(v[2]);
    let (lines, sel_line) = body_lines(deck, sp, list.width as usize, p);
    let offset = scroll_offset(sel_line, list.height as usize, lines.len());
    frame.render_widget(Paragraph::new(lines).scroll((offset as u16, 0)), list);

    rule(frame, v[3].y);
    let k = |s: &'static str| Span::styled(s, Style::default().fg(p.accent).add_modifier(Modifier::BOLD));
    let d = |s: &'static str| Span::styled(s, Style::default().fg(p.overlay0));
    let esc = if sp.query.is_empty() { " close" } else { " clear" };
    let foot = Line::from(vec![
        d("type to filter   "),
        k("↑ ↓"), d(" pick   "),
        k("↵"), d(" go   "),
        k("esc"), d(esc),
    ]);
    frame.render_widget(
        Paragraph::new(foot).alignment(Alignment::Center).style(band(p.surface0)),
        pad(v[4]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{build_deck, Context};
    use crate::state::FocusTarget;
    use crate::theme::Palette;
    use ratatui::{backend::TestBackend, Terminal};

    const DECK: &str = r#"
    {"result":{"snapshot":{
      "focused_workspace_id":"w1","focused_pane_id":"w1:p1",
      "workspaces":[
        {"workspace_id":"w1","label":"noc","number":1},
        {"workspace_id":"w2","label":"integrations","number":2}
      ],
      "tabs":[
        {"tab_id":"w1:t1","workspace_id":"w1","label":"1","number":1},
        {"tab_id":"w1:t2","workspace_id":"w1","label":"2","number":2},
        {"tab_id":"w2:t1","workspace_id":"w2","label":"1","number":1}
      ],
      "panes":[
        {"pane_id":"w1:p1","tab_id":"w1:t1","agent_status":"working","label":"rclaude","agent":"claude","terminal_title_stripped":"Alert severity update"},
        {"pane_id":"w1:p2","tab_id":"w1:t1","agent_status":"done","label":"claude","agent":"claude","terminal_title_stripped":"Herdr shortcut breakage"},
        {"pane_id":"w1:p3","tab_id":"w1:t2","agent_status":"unknown","terminal_title_stripped":"kubectl logs noc-api","cwd":"/Users/me/code/noc"},
        {"pane_id":"w2:p1","tab_id":"w2:t1","agent_status":"blocked","label":"claude","agent":"claude","terminal_title_stripped":"Okta SCIM sync retries"},
        {"pane_id":"w2:p2","tab_id":"w2:t1","agent_status":"idle","label":"codex","agent":"codex","terminal_title_stripped":"Jira webhook tests"}
      ]
    }}}"#;

    fn deck() -> Deck {
        build_deck(DECK, &Context::default()).unwrap()
    }
    fn ids(deck: &Deck, hits: &[Hit]) -> Vec<String> {
        hits.iter().map(|h| pane(deck, &h.loc).id.clone()).collect()
    }
    fn none() -> KeyModifiers {
        KeyModifiers::NONE
    }
    fn typed(sp: &mut Spotlight, d: &Deck, s: &str) {
        for c in s.chars() {
            sp.on_key(d, KeyCode::Char(c), none());
        }
    }

    #[test]
    fn fuzzy_matches_a_case_insensitive_subsequence_and_reports_positions() {
        let (marks, _) = fuzzy("Okta SCIM sync retries", "okt").unwrap();
        assert_eq!(marks, vec![0, 1, 2]);
        assert!(fuzzy("Okta SCIM sync retries", "zzz").is_none());
        assert!(fuzzy("abc", "").is_some(), "empty query matches anything");
    }

    #[test]
    fn fuzzy_prefers_the_tightest_run_over_the_first_letters_it_sees() {
        // a greedy left-to-right match would take the S of SCIM; the tight run is "sync"
        let (marks, _) = fuzzy("Okta SCIM sync", "sync").unwrap();
        assert_eq!(marks, vec![10, 11, 12, 13]);
        let (_, tight) = fuzzy("sync", "sync").unwrap();
        let (_, loose) = fuzzy("s-y-n-c", "sync").unwrap();
        assert!(tight < loose, "a contiguous match scores better");
    }

    #[test]
    fn empty_query_lists_who_needs_you_then_recent_then_the_rest() {
        let d = deck();
        let recent = vec!["w2:p2".to_string(), "w1:p1".to_string(), "gone:p9".to_string()];
        let s = sections(&d, "", &recent);
        let names: Vec<&str> = s.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec!["NEEDS YOU", "RECENT", "OTHER PANES"]);
        // blocked before done
        assert_eq!(ids(&d, &s[0].hits), vec!["w2:p1", "w1:p2"]);
        // recent order kept; the pane you're in (w1:p1) and vanished panes skipped
        assert_eq!(ids(&d, &s[1].hits), vec!["w2:p2"]);
        // everything else, minus the current pane, nothing listed twice
        assert_eq!(ids(&d, &s[2].hits), vec!["w1:p3"]);
    }

    #[test]
    fn the_pane_you_are_in_never_needs_you() {
        // make the current pane (w1:p1) the done one: you're already looking at it
        let json = DECK
            .replace(r#""focused_pane_id":"w1:p1""#, r#""focused_pane_id":"w1:p2""#);
        let d = build_deck(&json, &Context::default()).unwrap();
        let s = sections(&d, "", &[]);
        assert_eq!(ids(&d, &s[0].hits), vec!["w2:p1"]);
    }

    #[test]
    fn empty_sections_are_left_out() {
        let d = deck();
        let s = sections(&d, "", &[]);
        let names: Vec<&str> = s.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec!["NEEDS YOU", "OTHER PANES"]);
    }

    #[test]
    fn typing_filters_every_pane_by_title_with_marks() {
        let d = deck();
        let s = sections(&d, "okta", &[]);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].name, "1 MATCH");
        assert_eq!(ids(&d, &s[0].hits), vec!["w2:p1"]);
        assert_eq!(s[0].hits[0].marks, vec![0, 1, 2, 3]);
    }

    #[test]
    fn query_also_matches_workspace_agent_and_folder_after_titles() {
        let d = deck();
        // "codex" is only the agent of w2:p2; "integrations" only a workspace name
        assert_eq!(ids(&d, &sections(&d, "codex", &[])[0].hits), vec!["w2:p2"]);
        let hits = &sections(&d, "integrations", &[])[0].hits;
        assert_eq!(ids(&d, hits), vec!["w2:p1", "w2:p2"], "ties break worst status first");
        assert!(hits[0].marks.is_empty(), "nothing to underline in the title");
        // a title hit outranks a folder hit for the same query
        let noc = ids(&d, &sections(&d, "noc", &[])[0].hits);
        assert_eq!(noc[0], "w1:p3", "'kubectl logs noc-api' has noc in its title");
    }

    #[test]
    fn no_match_yields_an_empty_section_to_say_so() {
        let d = deck();
        let s = sections(&d, "qqqq", &[]);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].name, "NO MATCHES");
        assert!(s[0].hits.is_empty());
    }

    #[test]
    fn letters_type_into_the_query_and_reset_the_cursor() {
        let d = deck();
        let mut sp = Spotlight::new(vec![]);
        sp.on_key(&d, KeyCode::Down, none());
        assert_eq!(sp.sel, 1);
        typed(&mut sp, &d, "rk"); // r and digits are plain text here, not shortcuts
        assert_eq!(sp.query, "rk");
        assert_eq!(sp.sel, 0);
        sp.on_key(&d, KeyCode::Backspace, none());
        assert_eq!(sp.query, "r");
        sp.on_key(&d, KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert_eq!(sp.query, "", "ctrl-u clears");
    }

    #[test]
    fn arrows_tab_and_ctrl_n_p_move_and_clamp() {
        let d = deck();
        let mut sp = Spotlight::new(vec![]);
        sp.on_key(&d, KeyCode::Up, none());
        assert_eq!(sp.sel, 0);
        sp.on_key(&d, KeyCode::Tab, none());
        sp.on_key(&d, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(sp.sel, 2);
        for _ in 0..10 {
            sp.on_key(&d, KeyCode::Down, none());
        }
        assert_eq!(sp.sel, 3, "four rows: two need you, two others");
        sp.on_key(&d, KeyCode::Char('p'), KeyModifiers::CONTROL);
        sp.on_key(&d, KeyCode::BackTab, none());
        assert_eq!(sp.sel, 1);
    }

    #[test]
    fn enter_focuses_the_selected_pane() {
        let d = deck();
        let mut sp = Spotlight::new(vec![]);
        typed(&mut sp, &d, "jira");
        match sp.on_key(&d, KeyCode::Enter, none()) {
            Outcome::Focus(FocusTarget::Pane(id)) => assert_eq!(id, "w2:p2"),
            _ => panic!("expected focus"),
        }
    }

    #[test]
    fn esc_clears_a_query_first_then_closes() {
        let d = deck();
        let mut sp = Spotlight::new(vec![]);
        typed(&mut sp, &d, "ok");
        assert!(matches!(sp.on_key(&d, KeyCode::Esc, none()), Outcome::Redraw));
        assert_eq!(sp.query, "");
        assert!(matches!(sp.on_key(&d, KeyCode::Esc, none()), Outcome::Quit));
    }

    #[test]
    fn reconcile_keeps_the_cursor_on_a_real_row() {
        let d = deck();
        let mut sp = Spotlight::new(vec![]);
        sp.sel = 40;
        sp.reconcile(&d);
        assert_eq!(sp.sel, 3);
    }

    fn draw(sp: &Spotlight, w: u16, h: u16) -> String {
        let d = deck();
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let look = Look { palette: Palette::catppuccin(), glass: false };
        term.draw(|f| render(f, &d, sp, &look)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_titles_sections_paths_and_the_headline() {
        let s = draw(&Spotlight::new(vec![]), 100, 30);
        assert!(s.contains("NEEDS YOU"), "{s}");
        assert!(s.contains("Okta SCIM sync retries"), "{s}");
        assert!(s.contains("integrations ▸ 1"), "{s}");
        assert!(s.contains("1 blocked · 1 done"), "{s}");
        assert!(s.contains("jump to a pane"), "placeholder while empty:\n{s}");
    }

    #[test]
    fn renders_the_query_and_a_no_match_message() {
        let d = deck();
        let mut sp = Spotlight::new(vec![]);
        typed(&mut sp, &d, "qqqq");
        let s = draw(&sp, 100, 30);
        assert!(s.contains("qqqq"), "{s}");
        assert!(s.contains("Nothing matches"), "{s}");
    }

    #[test]
    fn does_not_panic_on_a_tiny_terminal() {
        draw(&Spotlight::new(vec![]), 10, 4);
        draw(&Spotlight::new(vec![]), 30, 8);
    }
}
