use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use combatlog::record::{Actor, Reader, Record};
use combatlog::text::{clock, clock_ms, short};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};

const HELP: &str = "combatread - reads a CombatLog file

usage:
  combatread FILE              browse the fight line by line
  combatread FILE --text       print every record as a readable line
  combatread FILE --json       print every record as JSON Lines
  combatread FILE --summary    damage and healing per player

keys:
  up/down pgup/pgdn home/end   move        enter   record details
  1 combat  2 events  3 all packets          p       party only
  /       filter by name or code             q       quit
";

#[derive(Clone, Copy, PartialEq)]
enum View {
    Combat,
    Events,
    All,
}

#[derive(Default)]
struct Totals {
    damage: f64,
    healing: f64,
    taken: f64,
    party: bool,
    first: Option<i64>,
    last: i64,
    targets: BTreeMap<String, f64>,
}

fn totals(records: &[Record]) -> BTreeMap<String, Totals> {
    let mut out: BTreeMap<String, Totals> = BTreeMap::new();
    for record in records {
        let Record::Hit { t, effect, value, source, target, .. } = record else { continue };
        let entry = out.entry(source.label()).or_default();
        entry.party |= source.party;
        entry.first.get_or_insert(*t);
        entry.last = *t;
        if effect == "damage" {
            entry.damage += value;
            *entry.targets.entry(target.label()).or_default() += value;
            out.entry(target.label()).or_default().taken += value;
        } else {
            entry.healing += value;
        }
    }
    out
}

fn actor(actor: &Actor) -> Span<'static> {
    let color = match actor.kind.as_str() {
        _ if actor.party => Color::Cyan,
        "player" => Color::White,
        "mob" => Color::Yellow,
        _ => Color::DarkGray,
    };
    Span::styled(actor.label(), Style::new().fg(color))
}

fn line(record: &Record) -> Line<'static> {
    let time = Span::styled(format!("{} ", clock_ms(record.time())), Style::new().fg(Color::DarkGray));
    let mut spans = vec![time];
    match record {
        Record::Hit { effect, value, spell, source, target, .. } => {
            let damage = effect == "damage";
            spans.push(actor(source));
            spans.push(Span::raw(" → "));
            spans.push(actor(target));
            spans.push(Span::styled(
                format!("  {} {}", short(*value), if damage { "dmg" } else { "heal" }),
                Style::new().fg(if damage { Color::Red } else { Color::Green }).add_modifier(Modifier::BOLD),
            ));
            if let Some(spell) = spell {
                spans.push(Span::styled(format!("  spell {spell}"), Style::new().fg(Color::DarkGray)));
            }
        }
        Record::Join { name, map, guild, .. } => {
            spans.push(Span::styled(format!("joined {} as {name}", map.as_deref().unwrap_or("?")), Style::new().fg(Color::Magenta).bold()));
            if let Some(guild) = guild {
                spans.push(Span::raw(format!(" [{guild}]")));
            }
        }
        Record::Leave { destination, .. } => {
            spans.push(Span::styled(format!("leaving to {}", destination.as_deref().unwrap_or("?")), Style::new().fg(Color::Magenta)));
        }
        Record::Entity { actor: who, guild, .. } => {
            spans.push(Span::raw(format!("+ {} ", who.kind)));
            spans.push(actor(who));
            if let Some(id) = who.id {
                spans.push(Span::styled(format!(" #{id}"), Style::new().fg(Color::DarkGray)));
            }
            if let Some(guild) = guild.as_deref().filter(|g| !g.is_empty()) {
                spans.push(Span::raw(format!(" [{guild}]")));
            }
        }
        Record::Party { event, members, .. } => {
            let names: Vec<&str> = members.iter().map(|m| m.name.as_str()).collect();
            spans.push(Span::styled(format!("party {event}: {}", names.join(", ")), Style::new().fg(Color::Cyan).bold()));
        }
        Record::Packet { dir, kind, code, params, .. } => {
            let code = code.map_or("?".into(), |c| c.to_string());
            spans.push(Span::styled(format!("{dir} {kind} {code} "), Style::new().fg(Color::Blue)));
            let mut text = params.to_string();
            if text.len() > 160 {
                text.truncate(text.floor_char_boundary(160));
                text.push('…');
            }
            spans.push(Span::styled(text, Style::new().fg(Color::DarkGray)));
        }
        Record::Session { version, source, .. } => spans.push(Span::raw(format!("session started: combatlog {version} on {source}"))),
        Record::End { .. } => spans.push(Span::raw("capture stopped")),
    }
    Line::from(spans)
}

fn plain(record: &Record) -> String {
    line(record).spans.iter().map(|s| s.content.as_ref()).collect()
}

struct App {
    records: Vec<Record>,
    name: String,
    view: View,
    party_only: bool,
    filter: String,
    typing: bool,
    rows: Vec<usize>,
    cursor: usize,
    detail: bool,
    height: usize,
}

impl App {
    fn new(records: Vec<Record>, name: String) -> Self {
        let mut app = Self { records, name, view: View::Combat, party_only: false, filter: String::new(), typing: false, rows: Vec::new(), cursor: 0, detail: false, height: 20 };
        app.refilter();
        app
    }

    fn matches(&self, record: &Record) -> bool {
        let shown = match (self.view, record) {
            (View::Combat, Record::Hit { .. }) => true,
            (View::Combat, _) => false,
            (View::Events, Record::Packet { .. }) => false,
            _ => true,
        };
        if !shown {
            return false;
        }
        if self.party_only
            && let Record::Hit { source, target, .. } = record
            && !source.party
            && !target.party
        {
            return false;
        }
        self.filter.is_empty() || plain(record).to_lowercase().contains(&self.filter.to_lowercase())
    }

    fn refilter(&mut self) {
        let at = self.rows.get(self.cursor).copied().unwrap_or(0);
        self.rows = (0..self.records.len()).filter(|&i| self.matches(&self.records[i])).collect();
        self.cursor = self.rows.partition_point(|&i| i < at).min(self.rows.len().saturating_sub(1));
    }

    fn selected(&self) -> Option<&Record> {
        self.rows.get(self.cursor).map(|&i| &self.records[i])
    }

    fn move_by(&mut self, delta: isize) {
        let last = self.rows.len().saturating_sub(1) as isize;
        self.cursor = (self.cursor as isize + delta).clamp(0, last.max(0)) as usize;
    }

    fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> bool {
        if self.typing {
            match code {
                KeyCode::Enter => self.typing = false,
                KeyCode::Esc => {
                    self.typing = false;
                    self.filter.clear();
                    self.refilter();
                }
                KeyCode::Backspace => {
                    self.filter.pop();
                    self.refilter();
                }
                KeyCode::Char(c) => {
                    self.filter.push(c);
                    self.refilter();
                }
                _ => {}
            }
            return true;
        }
        if self.detail {
            self.detail = false;
            return !matches!(code, KeyCode::Char('q'));
        }
        let page = self.height.max(1) as isize;
        match code {
            KeyCode::Char('q') | KeyCode::Esc => return false,
            KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => return false,
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.move_by(page),
            KeyCode::Home | KeyCode::Char('g') => self.cursor = 0,
            KeyCode::End | KeyCode::Char('G') => self.cursor = self.rows.len().saturating_sub(1),
            KeyCode::Enter => self.detail = self.selected().is_some(),
            KeyCode::Char('/') => self.typing = true,
            KeyCode::Char('p') => {
                self.party_only = !self.party_only;
                self.refilter();
            }
            KeyCode::Char(view @ ('1' | '2' | '3')) => {
                self.view = match view {
                    '1' => View::Combat,
                    '2' => View::Events,
                    _ => View::All,
                };
                self.refilter();
            }
            _ => {}
        }
        true
    }

    fn draw(&mut self, frame: &mut Frame) {
        let [top, body, bottom] = Layout::vertical([Constraint::Length(2), Constraint::Min(5), Constraint::Length(1)]).areas(frame.area());
        let [list, side] = Layout::horizontal([Constraint::Min(50), Constraint::Length(46)]).areas(body);
        let upto = self.rows.get(self.cursor).copied().map_or(0, |i| i + 1);
        let start = self.records.first().map_or(0, Record::time);
        let end = self.records.last().map_or(0, Record::time);
        let party = self.records[..upto].iter().rev().find_map(|r| match r {
            Record::Party { members, .. } => Some(members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ")),
            _ => None,
        });

        let view = match self.view {
            View::Combat => "combat",
            View::Events => "events",
            View::All => "all packets",
        };
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(vec![
                    Span::styled(self.name.clone(), Style::new().bold()),
                    Span::raw(format!("  {} → {}  {} records", clock(start), clock(end), self.records.len())),
                ]),
                Line::from(vec![Span::styled("party: ", Style::new().fg(Color::DarkGray)), Span::styled(party.unwrap_or_else(|| "-".into()), Style::new().fg(Color::Cyan))]),
            ]),
            top,
        );

        self.height = list.height.saturating_sub(2) as usize;
        let offset = self.cursor.saturating_sub(self.height / 2).min(self.rows.len().saturating_sub(self.height));
        let items: Vec<ListItem> = self.rows.iter().skip(offset).take(self.height).map(|&i| ListItem::new(line(&self.records[i]))).collect();
        let mut state = ListState::default().with_selected(Some(self.cursor - offset));
        let title = format!(" {view}{} · {}/{} ", if self.party_only { " · party" } else { "" }, if self.rows.is_empty() { 0 } else { self.cursor + 1 }, self.rows.len());
        frame.render_stateful_widget(
            List::new(items).block(Block::bordered().title(title)).highlight_style(Style::new().bg(Color::Rgb(40, 44, 56))),
            list,
            &mut state,
        );

        let totals = totals(&self.records[..upto]);
        let mut rows: Vec<_> = totals.iter().filter(|(_, t)| t.damage + t.healing > 0.0).collect();
        rows.sort_by(|a, b| (b.1.party, b.1.damage + b.1.healing).partial_cmp(&(a.1.party, a.1.damage + a.1.healing)).unwrap_or(std::cmp::Ordering::Equal));
        let mut lines = vec![Line::styled(format!("{:<16}{:>8}{:>8}{:>8}", "up to this line", "dmg", "dps", "heal"), Style::new().fg(Color::DarkGray))];
        for (name, t) in rows.iter().take(list.height as usize) {
            let seconds = t.first.map_or(0.0, |first| (t.last - first) as f64 / 1e6).max(1.0);
            let mut label = name.to_string();
            label.truncate(label.floor_char_boundary(15));
            lines.push(Line::from(vec![
                Span::styled(format!("{label:<16}"), Style::new().fg(if t.party { Color::Cyan } else { Color::White })),
                Span::styled(format!("{:>8}", short(t.damage)), Style::new().fg(Color::Red)),
                Span::raw(format!("{:>8}", short(t.damage / seconds))),
                Span::styled(format!("{:>8}", short(t.healing)), Style::new().fg(Color::Green)),
            ]));
            if let Some((target, value)) = t.targets.iter().max_by(|a, b| a.1.total_cmp(b.1)) {
                lines.push(Line::styled(format!("  └ {target} {}", short(*value)), Style::new().fg(Color::DarkGray)));
            }
        }
        frame.render_widget(Paragraph::new(lines).block(Block::bordered().title(" totals ")), side);

        let status = if self.typing {
            format!("/{}_", self.filter)
        } else if !self.filter.is_empty() {
            format!("filter: {}  ·  1 combat  2 events  3 all  p party  / filter  enter details  q quit", self.filter)
        } else {
            "1 combat  2 events  3 all  p party  / filter  enter details  q quit".into()
        };
        frame.render_widget(Paragraph::new(status).fg(Color::DarkGray), bottom);

        if self.detail
            && let Some(record) = self.selected()
        {
            let area = Rect { x: body.x + 4, y: body.y + 1, width: body.width.saturating_sub(8), height: body.height.saturating_sub(2) };
            let text = serde_json::to_string_pretty(record).unwrap_or_default();
            frame.render_widget(Clear, area);
            frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }).block(Block::bordered().title(format!(" {} · any key closes ", record.kind()))), area);
        }
    }
}

fn browse(terminal: &mut DefaultTerminal, app: &mut App) -> io::Result<()> {
    loop {
        terminal.draw(|frame| app.draw(frame))?;
        if let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
            && !app.key(key.code, key.modifiers)
        {
            return Ok(());
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let Some(path) = args.iter().find(|a| !a.starts_with("--")).map(PathBuf::from) else {
        eprintln!("no file given (see --help)");
        return ExitCode::from(2);
    };
    let records: Vec<Record> = match Reader::open(&path) {
        Ok(reader) => reader.collect(),
        Err(error) => {
            eprintln!("cannot read {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let flag = |name: &str| args.iter().any(|a| a == name);
    let mut out = io::BufWriter::new(io::stdout().lock());
    if flag("--json") {
        for record in &records {
            let _ = serde_json::to_writer(&mut out, record);
            let _ = out.write_all(b"\n");
        }
        return ExitCode::SUCCESS;
    }
    if flag("--text") {
        for record in &records {
            let _ = writeln!(out, "{}", plain(record));
        }
        return ExitCode::SUCCESS;
    }
    if flag("--summary") {
        let mut rows: Vec<_> = totals(&records).into_iter().filter(|(_, t)| t.damage + t.healing > 0.0).collect();
        rows.sort_by(|a, b| (b.1.damage + b.1.healing).total_cmp(&(a.1.damage + a.1.healing)));
        let _ = writeln!(out, "{:<24}{:>10}{:>10}{:>10}{:>10}  party", "name", "damage", "dps", "healing", "taken");
        for (name, t) in rows {
            let seconds = t.first.map_or(0.0, |first| (t.last - first) as f64 / 1e6).max(1.0);
            let _ = writeln!(out, "{name:<24}{:>10}{:>10}{:>10}{:>10}  {}", short(t.damage), short(t.damage / seconds), short(t.healing), short(t.taken), if t.party { "yes" } else { "" });
        }
        return ExitCode::SUCCESS;
    }
    drop(out);
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let mut app = App::new(records, name);
    let mut terminal = ratatui::init();
    let result = browse(&mut terminal, &mut app);
    ratatui::restore();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use combatlog::record::Member;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn sample() -> Vec<Record> {
        let hero = Actor { id: Some(10), kind: "player".into(), name: Some("Hero".into()), party: true, ..Default::default() };
        let mob = Actor { id: Some(50), kind: "mob".into(), name: Some("mob 812".into()), mob: Some(812), ..Default::default() };
        vec![
            Record::Party { t: 1_000_000, event: "list".into(), members: vec![Member { guid: "g".into(), name: "Hero".into() }] },
            Record::Hit { t: 2_000_000, effect: "damage".into(), value: 1500.0, spell: Some(3338), source: hero.clone(), target: mob.clone() },
            Record::Hit { t: 4_000_000, effect: "heal".into(), value: 300.0, spell: None, source: hero.clone(), target: hero },
        ]
    }

    fn screen(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(140, 20)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        terminal.backend().buffer().content().iter().map(|cell| cell.symbol()).collect()
    }

    #[test]
    fn the_timeline_and_the_totals_follow_the_cursor() {
        let mut app = App::new(sample(), "fight.msgpack.zst".into());
        let first = screen(&mut app);
        assert!(first.contains("Hero → mob 812  1.5k dmg"));
        assert!(first.contains("party: Hero"));
        assert!(first.contains("└ mob 812 1.5k"));
        app.key(KeyCode::End, KeyModifiers::NONE);
        assert!(screen(&mut app).contains("300"), "healing counted once the cursor reaches it");
    }

    #[test]
    fn views_and_filters_pick_the_rows() {
        let mut app = App::new(sample(), "f".into());
        assert_eq!(app.rows.len(), 2);
        app.key(KeyCode::Char('2'), KeyModifiers::NONE);
        assert_eq!(app.rows.len(), 3);
        app.key(KeyCode::Char('/'), KeyModifiers::NONE);
        for c in "heal".chars() {
            app.key(KeyCode::Char(c), KeyModifiers::NONE);
        }
        assert_eq!(app.rows.len(), 1);
        assert!(app.key(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.key(KeyCode::Char('q'), KeyModifiers::NONE));
    }
}
