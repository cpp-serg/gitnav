//! Drawing: the commit list (graph plus `logpretty` fields) and a status line.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use crate::app::{App, DeleteDialog, Dialog, HELP, Pick, Prompt, PromptKind, RangeList, Setting};
use crate::ops::{Deletion, DiffTool, RangeCommit, RangePair};
use crate::matcher;
use crate::repo::{MergeKind, RefKind};

/// Lane colours, in the order git cycles through them.
const LANE_COLORS: [Color; crate::graph::COLORS as usize] = [
    Color::Red,
    Color::Green,
    Color::Yellow,
    Color::Blue,
    Color::Magenta,
    Color::Cyan,
    Color::LightRed,
    Color::LightGreen,
    Color::LightYellow,
    Color::LightBlue,
    Color::LightMagenta,
    Color::LightCyan,
];

const CURSOR_BG: Color = Color::Indexed(238);
const SELECTED_BG: Color = Color::Indexed(17);
const CURSOR_SELECTED_BG: Color = Color::Indexed(24);
const MARK_GUTTER: Color = Color::Yellow;

pub fn draw(frame: &mut Frame, app: &mut App) {
    let [list, status] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(frame.area());
    let [gutter, list] = Layout::horizontal([Constraint::Length(1), Constraint::Min(1)]).areas(list);

    app.height = list.height as usize;
    app.width = frame.area().width as usize;
    app.settle();

    if let Some(pager) = &mut app.pager {
        // The commit's contents take the whole window above the status line.
        let area = Rect { x: gutter.x, width: gutter.width + list.width, ..list };
        pager.clamp(area.height as usize);
        let shown = Paragraph::new(pager.lines.clone()).scroll((pager.scroll as u16, pager.hscroll as u16));
        frame.render_widget(shown, area);
        let last = (pager.scroll + area.height as usize).min(pager.lines.len());
        let info = format!(" {}  lines {}-{} of {}", pager.title, pager.scroll + 1, last, pager.lines.len());
        let hint = "q close ";
        let pad = (status.width as usize).saturating_sub(info.chars().count() + hint.len());
        let style = Style::new().fg(Color::Black).bg(Color::Gray);
        frame.render_widget(Line::styled(format!("{info}{}{hint}", " ".repeat(pad)), style), status);
        return;
    }
    if let Some(ranges) = &mut app.ranges {
        // The range-diff's pairs, like the pager, over the whole window.
        let area = Rect { x: gutter.x, width: gutter.width + list.width, ..list };
        draw_ranges(frame, ranges, area, status);
        return;
    }

    // Each row's commit line and then the connector lines under it, while the screen has room;
    // for each line, its row and whether it is the commit's own.
    let mut lines: Vec<Line> = Vec::new();
    let mut owners: Vec<(usize, bool)> = Vec::new();
    for row in app.offset..app.len() {
        if lines.len() >= app.height {
            break;
        }
        lines.push(commit_line(app, row));
        owners.push((row, true));
        for cells in app.graph.get(row).map_or(&[][..], |r| &r.below) {
            lines.push(connector_line(cells));
            owners.push((row, false));
        }
    }
    lines.truncate(app.height);
    frame.render_widget(Paragraph::new(lines).scroll((0, app.hscroll as u16)), list);

    let buf = frame.buffer_mut();
    for (y, &(row, own)) in (list.y..list.bottom()).zip(&owners) {
        // A connector line is selected along with the rows on both sides of it.
        let selected = app.is_selected(row) && (own || app.is_selected(row + 1));
        let bg = match (own && row == app.cursor, selected) {
            (true, true) => Some(CURSOR_SELECTED_BG),
            (true, false) => Some(CURSOR_BG),
            (false, true) => Some(SELECTED_BG),
            (false, false) => None,
        };
        if let Some(bg) = bg {
            // Only where nothing set a background, so match highlights stay visible.
            for x in list.left()..list.right() {
                let cell = &mut buf[(x, y)];
                if cell.bg == Color::Reset {
                    cell.set_bg(bg);
                }
            }
        }
        if selected {
            buf[(gutter.x, y)].set_char('▍').set_fg(MARK_GUTTER);
        } else if own && app.head_row == Some(row) {
            buf[(gutter.x, y)].set_char('▶').set_fg(head_color(app, row));
        }
    }

    match &app.prompt {
        Some(prompt) => {
            let (line, cursor_x) = prompt_line(app, prompt, status.width as usize);
            frame.render_widget(line, status);
            frame.set_cursor_position((status.x + cursor_x, status.y));
        }
        None => frame.render_widget(status_line(app, status.width as usize), status),
    }
    if app.help.is_some() {
        draw_help(frame, app);
    }
    if let Some(dialog) = &app.dialog {
        draw_dialog(frame, dialog);
    }
    if let Some(dialog) = &app.delete {
        draw_delete(frame, dialog);
    }
    if let Some(pick) = &app.pick {
        draw_pick(frame, pick);
    }
    if let Some(cursor) = app.settings {
        draw_settings(frame, app, cursor);
    }
}

/// The range-diff's pairs, one line each, old and new side by side, the cursor's highlighted;
/// the status line counts each kind.
fn draw_ranges(frame: &mut Frame, ranges: &mut RangeList, area: Rect, status: Rect) {
    ranges.clamp(area.height as usize);
    let lines: Vec<Line> = ranges
        .pairs
        .iter()
        .enumerate()
        .skip(ranges.offset)
        .take(area.height as usize)
        .map(|(i, pair)| {
            let line = range_line(pair, area.width as usize);
            if i == ranges.cursor { line.style(Style::new().bg(CURSOR_BG)) } else { line }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
    let count = |mark| ranges.pairs.iter().filter(|p| p.mark == mark).count();
    let info = format!(
        " {}  = {}  ! {}  < {}  > {}",
        ranges.title,
        count('='),
        count('!'),
        count('<'),
        count('>')
    );
    let hint = "j k move  Enter show  q close ";
    let pad = (status.width as usize).saturating_sub(info.chars().count() + hint.len());
    let style = Style::new().fg(Color::Black).bg(Color::Gray);
    frame.render_widget(Line::styled(format!("{info}{}{hint}", " ".repeat(pad)), style), status);
}

/// A range-diff pair in `width` columns: the old commit, the mark (`=` same, `!` changed, `<`
/// only old, `>` only new), the new commit; each side its number, short id and subject.
fn range_line(pair: &RangePair, width: usize) -> Line<'static> {
    let side_width = width.saturating_sub(5) / 2;
    let quiet = pair.mark == '=';
    let side = |commit: &Option<RangeCommit>| -> Vec<Span<'static>> {
        let Some(c) = commit else {
            return vec![Span::styled(format!("{:<side_width$}", "  -  -------"), Style::new().fg(Color::DarkGray))];
        };
        let head = format!("{:>3}  {}  ", c.number, crate::repo::short(c.oid));
        let room = side_width.saturating_sub(head.chars().count());
        let subject: String = c.subject.chars().take(room).collect();
        let pad = room - subject.chars().count();
        vec![
            Span::styled(format!("{:>3}  ", c.number), Style::new().fg(Color::DarkGray)),
            Span::styled(format!("{}  ", crate::repo::short(c.oid)), Style::new().fg(Color::Yellow)),
            Span::styled(subject + &" ".repeat(pad), if quiet { Style::new().fg(Color::Gray) } else { Style::new() }),
        ]
    };
    let mark_style = match pair.mark {
        '!' => Style::new().fg(Color::Yellow),
        '<' => Style::new().fg(Color::Red),
        '>' => Style::new().fg(Color::Green),
        _ => Style::new().fg(Color::DarkGray),
    };
    let mut spans = side(&pair.old);
    spans.push(Span::styled(format!("  {}  ", pair.mark), mark_style.add_modifier(Modifier::BOLD)));
    spans.extend(side(&pair.new));
    Line::from(spans)
}

/// The settings dialog (`ss`): each setting's key, name and value, the cursor on one.
fn draw_settings(frame: &mut Frame, app: &App, cursor: usize) {
    let label_width = Setting::ALL.iter().map(|s| s.label().len()).max().unwrap_or(0);
    let lines: Vec<Line> = Setting::ALL
        .iter()
        .enumerate()
        .map(|(i, &setting)| {
            let mut spans = vec![
                Span::styled(format!(" {} ", setting.key()), Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::raw(format!(" {:<label_width$}  ", setting.label())),
                Span::styled(app.setting(setting), Style::new().add_modifier(Modifier::BOLD)),
            ];
            if setting == Setting::Tool && !app.diff_tool.available() {
                spans.push(Span::styled(format!("  not installed: {} instead", DiffTool::Git.name()), Style::new().fg(Color::Gray)));
            }
            let line = Line::from(spans);
            if i == cursor { line.style(Style::new().bg(CURSOR_BG)) } else { line }
        })
        .collect();
    let hint = " j k move  Enter change  o d t … change that one  Esc close ";
    let width = lines.iter().map(Line::width).chain([hint.chars().count() + 2]).max().unwrap_or(0) as u16 + 2;
    let area = frame.area();
    let height = (lines.len() as u16 + 2).min(area.height);
    let popup = Rect {
        x: area.width.saturating_sub(width) / 2,
        y: area.height.saturating_sub(height) / 2,
        width: width.min(area.width),
        height,
    };
    let block = Block::bordered()
        .title(" Settings ")
        .title_bottom(Line::from(hint).right_aligned())
        .border_style(Style::new().fg(Color::Cyan));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

/// The list to pick what to copy from: numbered, with where each was found, scrolled to keep
/// the cursor in view.
fn draw_pick(frame: &mut Frame, pick: &Pick) {
    let name_width = pick.items.iter().map(|(t, _)| t.chars().count()).max().unwrap_or(0);
    let lines: Vec<Line> = pick
        .items
        .iter()
        .enumerate()
        .map(|(i, (text, note))| {
            let number = if i < 9 { format!(" {} ", i + 1) } else { "   ".into() };
            let line = Line::from(vec![
                Span::styled(number, Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::styled(format!("{text:<name_width$}"), Style::new().add_modifier(Modifier::BOLD)),
                Span::styled(if note.is_empty() { String::new() } else { format!("  {note}") }, Style::new().fg(Color::Gray)),
            ]);
            if i == pick.cursor { line.style(Style::new().bg(CURSOR_BG)) } else { line }
        })
        .collect();
    let hint = " j k move  Enter copy  1-9 copy that one  Esc cancel ";
    let width = lines
        .iter()
        .map(Line::width)
        .chain([hint.chars().count() + 2, pick.title.chars().count() + 4])
        .max()
        .unwrap_or(0) as u16
        + 2;
    let area = frame.area();
    let height = (lines.len() as u16 + 2).min(area.height);
    let popup = Rect {
        x: area.width.saturating_sub(width) / 2,
        y: area.height.saturating_sub(height) / 2,
        width: width.min(area.width),
        height,
    };
    let inner = height.saturating_sub(2).max(1) as usize;
    let scroll = pick.cursor.saturating_sub(inner - 1) as u16;
    let block = Block::bordered()
        .title(format!(" {} ", pick.title))
        .title_bottom(Line::from(hint).right_aligned())
        .border_style(Style::new().fg(Color::Cyan));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).scroll((scroll, 0)).block(block), popup);
}

/// The key list in a bordered popup over the commits, scrolled when it does not fit.
fn draw_help(frame: &mut Frame, app: &mut App) {
    let key_width = HELP.iter().map(|(k, _)| k.chars().count()).max().unwrap_or(0);
    let lines: Vec<Line> = HELP
        .iter()
        .map(|&(key, text)| {
            if key.is_empty() {
                Line::styled(text, Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD))
            } else {
                Line::from(vec![
                    Span::styled(format!("  {key:<key_width$}  "), Style::new().fg(Color::Cyan)),
                    Span::raw(text),
                ])
            }
        })
        .collect();
    let width = lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 4;
    let area = frame.area();
    let popup = Rect {
        x: area.width.saturating_sub(width) / 2,
        y: area.height.saturating_sub(lines.len() as u16 + 2) / 2,
        width: width.min(area.width),
        height: (lines.len() as u16 + 2).min(area.height),
    };
    let max_scroll = lines.len().saturating_sub(popup.height.saturating_sub(2) as usize);
    let scroll = app.help.unwrap_or(0).min(max_scroll);
    app.help = Some(scroll);

    let block = Block::bordered()
        .title(" keys ")
        .title_bottom(Line::from(" ? Esc q close ").right_aligned())
        .border_style(Style::new().fg(Color::Gray));
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines).block(block).scroll((scroll as u16, 0)),
        popup,
    );
}

/// The delete checklist: one line per branch or tag, ticked or not, with the cursor on one.
fn draw_delete(frame: &mut Frame, dialog: &DeleteDialog) {
    if dialog.confirm {
        return draw_delete_worktrees(frame, dialog);
    }
    let kind_width = dialog.entries.iter().map(|(d, _, _)| d.label().0.len()).max().unwrap_or(0);
    let name_width = dialog.entries.iter().map(|(d, _, _)| d.label().1.chars().count()).max().unwrap_or(0);
    let mut lines: Vec<Line> = Vec::new();
    for (i, (what, warning, ticked)) in dialog.entries.iter().enumerate() {
        let (kind, name) = what.label();
        let mut spans = vec![
            Span::raw(if *ticked { " [x] " } else { " [ ] " }),
            Span::styled(format!("{kind:<kind_width$}  "), Style::new().fg(Color::Cyan)),
            Span::styled(format!("{name:<name_width$}"), Style::new().add_modifier(Modifier::BOLD)),
        ];
        if let Some(warning) = warning {
            // Each part in its own style: what would be lost stands out.
            for (k, part) in warning.split("; ").enumerate() {
                spans.push(Span::styled(if k == 0 { "  " } else { "; " }, Style::new().fg(Color::Yellow)));
                let style = if part.starts_with("UNCOMMITTED CHANGES") {
                    LOUD
                } else if part.contains("untracked file") {
                    BRIGHT
                } else {
                    Style::new().fg(Color::Yellow)
                };
                spans.push(Span::styled(part.to_string(), style));
            }
        }
        let mut line = Line::from(spans);
        if i == dialog.cursor {
            line = line.style(Style::new().bg(CURSOR_BG));
        }
        lines.push(line);
    }
    if !dialog.notes.is_empty() {
        lines.push(Line::raw(""));
        lines.extend(dialog.notes.iter().map(|n| Line::styled(format!(" {n}"), Style::new().fg(Color::Gray))));
    }
    let hint = " Space tick  a all  Enter delete  Esc cancel ";
    let width = lines.iter().map(Line::width).chain([hint.len() + 2]).max().unwrap_or(0) as u16 + 4;
    let area = frame.area();
    let height = lines.len() as u16 + 2;
    let popup = Rect {
        x: area.width.saturating_sub(width) / 2,
        y: area.height.saturating_sub(height) / 2,
        width: width.min(area.width),
        height: height.min(area.height),
    };
    let block = Block::bordered()
        .title(format!(" Delete at {} ", dialog.short))
        .title_bottom(Line::from(hint).right_aligned())
        .border_style(Style::new().fg(Color::LightRed));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

/// What must not be missed: uncommitted changes that a deletion would lose.
const LOUD: Style = Style::new().fg(Color::White).bg(Color::Red).add_modifier(Modifier::BOLD);
/// Lost as well, if less likely to matter: untracked files in a worktree that goes.
const BRIGHT: Style = Style::new().fg(Color::Black).bg(Color::LightYellow).add_modifier(Modifier::BOLD);

/// After Enter with worktrees ticked: each worktree that goes with its branch, and a red banner
/// for any with uncommitted changes, which then take Y (shift) to delete.
fn draw_delete_worktrees(frame: &mut Frame, dialog: &DeleteDialog) {
    let chosen = dialog.chosen();
    let mut lines: Vec<Line> = vec![Line::raw("")];
    let mut risky = false;
    for what in &chosen {
        let Deletion::Worktree { name, branch, changed, untracked, .. } = what else { continue };
        lines.push(Line::from(vec![
            Span::raw(" WT "),
            Span::styled(name.clone(), Style::new().fg(Color::LightCyan).add_modifier(Modifier::BOLD)),
            Span::raw(" is removed, with everything in it."),
        ]));
        if let Some(b) = branch {
            let goes = chosen.contains(&Deletion::LocalBranch(b.clone()));
            lines.push(Line::from(vec![
                Span::raw(" Branch "),
                Span::styled(b.clone(), Style::new().add_modifier(Modifier::BOLD)),
                Span::raw(if goes { ", checked out there, is deleted too." } else { ", checked out there, stays." }),
            ]));
        }
        if *changed > 0 {
            risky = true;
            let files = if *changed == 1 { "FILE" } else { "FILES" };
            let text = format!("  ⚠  UNCOMMITTED CHANGES IN {changed} TRACKED {files} THERE WILL BE LOST  ⚠  ");
            let blank = " ".repeat(text.chars().count());
            lines.push(Line::raw(""));
            for t in [blank.clone(), text, blank] {
                lines.push(Line::from(vec![Span::raw(" "), Span::styled(t, LOUD)]));
            }
        }
        if *untracked > 0 {
            let files = if *untracked == 1 { "file" } else { "files" };
            lines.push(Line::from(vec![Span::raw(" "), Span::styled(format!(" ALSO {untracked} UNTRACKED {} THERE ", files.to_uppercase()), BRIGHT)]));
        }
        lines.push(Line::raw(""));
    }
    // Branches checked out in a ticked worktree are named above already.
    let named = |c: &Deletion| {
        chosen.iter().any(|w| matches!((w, c), (Deletion::Worktree { branch: Some(w), .. }, Deletion::LocalBranch(b)) if w == b))
    };
    let others = chosen.iter().filter(|c| !c.is_worktree() && !named(c)).count();
    if others > 0 {
        lines.push(Line::raw(format!(" And {others} more ticked, deleted with them.")));
        lines.push(Line::raw(""));
    }
    let hint = if risky { " Y (shift) delete them all  n back " } else { " y delete them all  n back " };
    let width = lines.iter().map(Line::width).chain([hint.len() + 2]).max().unwrap_or(0) as u16 + 4;
    let area = frame.area();
    let height = lines.len() as u16 + 2;
    let popup = Rect {
        x: area.width.saturating_sub(width) / 2,
        y: area.height.saturating_sub(height) / 2,
        width: width.min(area.width),
        height: height.min(area.height),
    };
    let title = if risky { " Remove worktrees with uncommitted changes? " } else { " Remove these worktrees? " };
    let block = Block::bordered()
        .title(Span::styled(title, if risky { LOUD } else { Style::new().fg(Color::LightRed) }))
        .title_bottom(Line::from(hint).right_aligned())
        .border_style(Style::new().fg(Color::LightRed).add_modifier(Modifier::BOLD));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

fn draw_dialog(frame: &mut Frame, dialog: &Dialog) {
    let mut lines: Vec<Line> = dialog.lines.iter().map(|l| Line::raw(l.as_str())).collect();
    lines.push(Line::raw(""));
    for &(key, text, _) in &dialog.choices {
        lines.push(Line::from(vec![
            Span::styled(format!("  {key}  "), Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
            Span::raw(text),
        ]));
    }
    let width = lines
        .iter()
        .map(Line::width)
        .chain([dialog.title.chars().count() + 2])
        .max()
        .unwrap_or(0) as u16
        + 4;
    let area = frame.area();
    let height = lines.len() as u16 + 2;
    let popup = Rect {
        x: area.width.saturating_sub(width) / 2,
        y: area.height.saturating_sub(height) / 2,
        width: width.min(area.width),
        height: height.min(area.height),
    };
    let block = Block::bordered()
        .title(format!(" {} ", dialog.title))
        .title_bottom(Line::from(" Esc close ").right_aligned())
        .border_style(Style::new().fg(Color::Yellow));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

/// The layout head's colour: green for HEAD, magenta for a commit chosen with `@`.
fn head_color(app: &App, row: usize) -> Color {
    let chosen = app.view.head.is_some_and(|h| app.history.commits[row].oid == h);
    if chosen { Color::LightMagenta } else { Color::LightGreen }
}

fn lane(i: u8) -> Color {
    LANE_COLORS[i as usize % LANE_COLORS.len()]
}

fn weight(heavy: bool) -> Modifier {
    if heavy { Modifier::BOLD } else { Modifier::empty() }
}

/// A connector line between two commits' lines: the graph alone.
fn connector_line(cells: &[crate::graph::Cell]) -> Line<'static> {
    let spans = cells.iter().flat_map(|cell| {
        let (glyph, conn) = cell.shown();
        [
            Span::styled(glyph.to_string(), Style::new().fg(lane(cell.color)).add_modifier(weight(cell.v_heavy || cell.h_heavy))),
            Span::styled(conn.to_string(), Style::new().fg(lane(cell.conn_color)).add_modifier(weight(cell.conn_heavy))),
        ]
    });
    Line::from(spans.collect::<Vec<_>>())
}

/// One row, formatted like `logpretty`: `%h - (%as) %s -%d(%an)` after the graph.
fn commit_line(app: &App, row: usize) -> Line<'_> {
    let c = &app.history.commits[row];
    let mut spans: Vec<Span> = Vec::new();
    let is_head = app.head_row == Some(row);
    let cells = app.graph.get(row).map_or(&[][..], |r| &r.cells);
    for cell in cells {
        let (glyph, conn) = cell.shown();
        let style = Style::new().fg(lane(cell.color)).add_modifier(weight(cell.v_heavy || cell.h_heavy));
        // With first parents only, a merge's other side is not drawn: mark the merge.
        let hidden_merge = glyph == '●' && c.merge && app.view.first_parent;
        let (glyph, style) = match glyph {
            '●' if is_head => ('◉', Style::new().fg(head_color(app, row)).add_modifier(Modifier::BOLD)),
            '●' if c.is_worktree() => ('◌', Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            '●' if hidden_merge => ('◆', style.add_modifier(Modifier::BOLD)),
            '●' if c.merge => (merge_glyph(app.merge_kinds.get(&c.oid)), style),
            '●' if c.deleted => ('○', style),
            g => (g, style),
        };
        spans.push(Span::styled(glyph.to_string(), style));
        let conn_style = Style::new().fg(lane(cell.conn_color)).add_modifier(weight(cell.conn_heavy));
        if hidden_merge && conn == ' ' {
            // A stub for the merged side that is not shown. With a line to the right only the
            // one-character gap is free for it.
            let last = std::ptr::eq(cell, cells.last().unwrap());
            spans.push(Span::styled(if last { "━┄ " } else { "━" }, style));
        } else {
            spans.push(Span::styled(conn.to_string(), conn_style));
        }
    }

    let text_start = spans.len();
    let bold = Modifier::BOLD;
    let id_style = if is_head {
        // The head's hash as a badge, so the row stands out.
        Style::new().fg(Color::Black).bg(head_color(app, row)).add_modifier(bold)
    } else if c.is_worktree() {
        Style::new().fg(Color::Yellow).add_modifier(bold)
    } else {
        Style::new().fg(Color::Blue).add_modifier(bold)
    };
    spans.push(Span::styled(c.short_id(), id_style));
    // A merge whose other side is hidden: a long dash too, besides its ◆.
    let sep = if c.merge && app.view.first_parent { " — " } else { " - " };
    spans.push(Span::raw(sep));
    spans.push(Span::styled(format!("({})", c.date), Style::new().fg(Color::Green).add_modifier(bold)));
    spans.push(Span::raw(" "));
    let summary_style = Style::new().fg(Color::White).add_modifier(bold);
    // A merge's leading "Merge" or "Merged", set apart from the rest of the subject.
    let word = ["Merged", "Merge"].into_iter().find(|w| c.merge && c.summary.starts_with(w));
    if let Some(word) = word {
        spans.push(Span::styled(word, Style::new().fg(Color::LightMagenta).add_modifier(bold)));
        spans.push(Span::styled(&c.summary[word.len()..], summary_style));
    } else {
        spans.push(Span::styled(c.summary.as_str(), summary_style));
    }
    spans.push(Span::raw(" "));
    spans.push(Span::styled("-", Style::new().fg(Color::White).add_modifier(Modifier::DIM)));
    if let Some(decs) = app.history.decorations.get(&row) {
        // As one badge, the worktrees in their own colour; the text is `History::line`'s.
        let badge = |color: Color| Style::new().fg(color).add_modifier(bold | Modifier::REVERSED);
        spans.push(Span::styled(" (", badge(Color::LightYellow)));
        for (i, d) in decs.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(", ", badge(Color::LightYellow)));
            }
            let color = if d.kind == RefKind::Worktree { Color::LightCyan } else { Color::LightYellow };
            spans.push(Span::styled(d.name.clone(), badge(color)));
        }
        spans.push(Span::styled(")", badge(Color::LightYellow)));
    }
    spans.push(Span::styled(format!("({})", c.author), Style::new().fg(Color::Blue)));
    if c.deleted {
        // Commits no ref reaches: dim the text, keep the graph as it is.
        for span in &mut spans[text_start..] {
            span.style = span.style.add_modifier(Modifier::DIM | Modifier::ITALIC);
        }
    }
    // The search's matches, or else the filter's.
    let query = app.search.as_deref().or(app.filter.as_deref());
    if let Some(positions) = query.and_then(|q| matcher::find(q, &app.history.line(row), app.match_mode)) {
        let text = spans.split_off(text_start);
        spans.extend(highlight(text, &positions));
    }
    // After the hash, how many commits the merge brought in. Added after the highlighting,
    // which counts characters of the row's text.
    if marked_merge(app, row) {
        let count = Span::styled(format!(" +{}", c.merged), Style::new().fg(Color::LightCyan).add_modifier(bold));
        insert_at(&mut spans, text_start, c.short_id().chars().count(), count);
    }
    Line::from(spans)
}

/// A merge's glyph by what it did (`repo::MergeKind`), or the plain one while not known.
fn merge_glyph(kind: Option<&MergeKind>) -> char {
    match kind {
        Some(MergeKind::Forced) => '⊙',
        Some(MergeKind::Clean) => '⊕',
        Some(MergeKind::Resolved) => '⊗',
        Some(MergeKind::Unknown) | None => '●',
    }
}

/// Inserts `new` `chars` characters into the spans from `from` on, splitting a span if needed.
fn insert_at<'a>(spans: &mut Vec<Span<'a>>, from: usize, chars: usize, new: Span<'a>) {
    let mut left = chars;
    for i in from..spans.len() {
        let len = spans[i].content.chars().count();
        if left <= len {
            if left < len {
                let split = spans[i].content.char_indices().nth(left).map_or(0, |(b, _)| b);
                let (head, tail) = spans[i].content.split_at(split);
                let (head, tail) = (head.to_string(), tail.to_string());
                let style = spans[i].style;
                spans[i] = Span::styled(head, style);
                spans.insert(i + 1, Span::styled(tail, style));
            }
            spans.insert(i + 1, new);
            return;
        }
        left -= len;
    }
    spans.push(new);
}

/// A merge whose other side is not shown (first parents only).
fn marked_merge(app: &App, row: usize) -> bool {
    app.view.first_parent && app.history.commits[row].merge
}


/// Splits `spans` so that the characters at `positions` (counted across all of them) stand
/// out.
fn highlight<'a>(spans: Vec<Span<'a>>, positions: &[usize]) -> Vec<Span<'a>> {
    let mark = |s: Style| s.bg(Color::Yellow).fg(Color::Black).remove_modifier(Modifier::REVERSED);
    let mut out = Vec::new();
    let mut next = positions.iter().copied().peekable();
    let mut i = 0;
    for span in spans {
        let mut run = String::new();
        let mut run_marked = false;
        for ch in span.content.chars() {
            let marked = next.peek() == Some(&i);
            if marked {
                next.next();
            }
            if marked != run_marked && !run.is_empty() {
                let style = if run_marked { mark(span.style) } else { span.style };
                out.push(Span::styled(std::mem::take(&mut run), style));
            }
            run_marked = marked;
            run.push(ch);
            i += 1;
        }
        if !run.is_empty() {
            out.push(Span::styled(run, if run_marked { mark(span.style) } else { span.style }));
        }
    }
    out
}

/// The query being typed, and where the terminal cursor goes in it.
fn prompt_line(app: &App, prompt: &Prompt, width: usize) -> (Line<'static>, u16) {
    let label = match prompt.kind {
        PromptKind::Search => "/".to_string(),
        PromptKind::Filter => "filter: ".to_string(),
    };
    let found = match prompt.kind {
        PromptKind::Search if app.search.is_some() => format!("{} found", app.search_hits),
        PromptKind::Filter if app.filter.is_some() => format!("{} of {}", app.len(), app.total()),
        _ => String::new(),
    };
    let right = format!("{found}  {}  ^F fuzzy/exact  ^T case ", app.match_mode.describe());
    let left = format!("{label}{}", prompt.input);
    let cursor = left.chars().count() as u16;
    let pad = width.saturating_sub(left.chars().count() + right.chars().count());
    let line = Line::from(vec![
        Span::raw(left),
        Span::raw(" ".repeat(pad)),
        Span::styled(right, Style::new().fg(Color::DarkGray)),
    ]);
    (line, cursor)
}

fn status_line(app: &App, width: usize) -> Line<'_> {
    let style = Style::new().fg(Color::Black).bg(Color::Gray);
    let mut left = if app.len() == 0 {
        " no commits".to_string()
    } else {
        let c = &app.history.commits[app.cursor];
        format!(" {}  {}/{}", c.short_id(), app.cursor + 1, app.len())
    };
    if !app.marks.is_empty() {
        left += &format!("  {} marked", app.marks.len());
    }
    if app.head_only {
        left += "  head only";
    }
    if app.view.first_parent {
        left += "  first parent";
    }
    if let Some(q) = &app.filter {
        left += &format!("  filter: {q}");
    }
    if app.ref_filter.any() {
        left += &format!("  only: {}", app.ref_filter.names().join(", "));
    }
    if app.filter.is_some() || app.ref_filter.any() {
        left += &format!(" ({} of {})", app.len(), app.total());
    }
    if let Some(q) = &app.search {
        left += &format!("  /{q} ({})", app.search_hits);
    }
    if app.visual.is_some() {
        left += "  -- VISUAL --";
    }
    if let (Some(_), Some(r)) = (app.view.head, app.head_row) {
        left += &format!("  head: {}", app.history.commits[r].short_id());
    }
    if app.history.rebasing {
        left += "  -- REBASE IN PROGRESS --";
    }
    let watch = if app.watch { format!("watch {}s", app.interval.as_secs()) } else { "watch off".into() };
    let hidden = match (app.view.hide.len(), app.view.hiding) {
        (0, _) => String::new(),
        (n, true) => format!("hidden: {n}  "),
        (n, false) => format!("hidden: {n} (shown)  "),
    };
    let mut right = format!(
        "{}{}  deleted: {}  {hidden}{}  ? help",
        app.view.order.name(),
        if app.view.refs_only { "  refs only" } else { "" },
        app.view.deleted.name(),
        watch
    );
    if app.prefix == Some('s') {
        // What the second key changes, with the values now.
        let settings: Vec<String> = Setting::ALL.iter().map(|&s| format!("{} {}", s.key(), app.setting(s))).collect();
        right = format!("{}  s all", settings.join("  "));
    }
    if let Some(m) = &app.message {
        right = format!("{m}  |  {right}");
    }
    let pending = format!(
        "{}{}  {right} ",
        app.count.map(|c| c.to_string()).unwrap_or_default(),
        app.prefix.map(String::from).unwrap_or_default()
    );
    let pad = width.saturating_sub(left.chars().count() + pending.chars().count());
    Line::styled(format!("{left}{}{pending}", " ".repeat(pad)), style)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::{Commit, Decoration, History, RefKind, View};

    fn app() -> App {
        let commit = |id: u8, summary: &str, parents: Vec<usize>| Commit {
            oid: git2::Oid::from_bytes(&[id; 20]).unwrap(),
            parents,
            author: "Ann".into(),
            date: "2026-10-07".into(),
            summary: summary.into(),
            time: 0,
            merge: false,
            merged: 0,
            deleted: false,
        };
        let mut history = History {
            commits: vec![commit(1, "Update home-lab.md", vec![1]), commit(2, "Add tests", vec![])],
            head: Some(0),
            ..History::default()
        };
        history.decorations.insert(
            0,
            vec![Decoration { kind: RefKind::Head, name: "HEAD -> main".into(), full: None }],
        );
        App::new(history, View::default())
    }

    fn text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn s_lists_the_settings_on_the_status_line() {
        let mut a = app();
        assert!(!text(&status_line(&a, 200)).contains("o topo"));
        a.prefix = Some('s');
        let shown = text(&status_line(&a, 200));
        assert!(shown.contains("o topo  d hide  t diffnav  p off  r off  w off  h hide (none set)  s all"), "{shown}");
    }

    #[test]
    fn range_pairs_side_by_side() {
        let id = git2::Oid::from_bytes(&[7; 20]).unwrap();
        let side = |n, subject: &str| Some(RangeCommit { number: n, oid: id, subject: subject.into() });
        let line = |old, mark, new| text(&range_line(&RangePair { old, new, mark, text: String::new() }, 45));
        let both = line(side(1, "a long subject that will not fit"), '!', side(12, "short"));
        assert_eq!(both, "  1  0707070  a long  !   12  0707070  short ");
        assert_eq!(line(None, '>', side(2, "new")), "  -  -------          >    2  0707070  new   ");
        assert_eq!(both.chars().count(), 5 + 2 * 20, "each side gets half of what the mark leaves");
    }

    #[test]
    fn row_text_is_what_matching_sees() {
        let a = app();
        for row in 0..2 {
            let line = commit_line(&a, row);
            assert!(text(&line).ends_with(&a.history.line(row)), "{}", text(&line));
        }
    }

    #[test]
    fn merges_get_a_long_dash_with_first_parents_only() {
        let mut a = app();
        a.history.commits[1].merge = true;
        assert!(text(&commit_line(&a, 1)).contains(" - "));
        a.view.first_parent = true;
        let line = text(&commit_line(&a, 1));
        assert!(line.contains("◆") && line.contains(" — "), "{line}");
        assert!(text(&commit_line(&a, 0)).contains(" - "), "not a merge");
    }

    #[test]
    fn merges_with_first_parents_only() {
        let mut a = app();
        a.history.commits[1].merge = true;
        a.history.commits[1].merged = 7;
        a.history.commits[1].summary = "Merge branch 'feature-x' into main".into();
        assert!(!text(&commit_line(&a, 1)).contains("+7"), "all parents shown: nothing added");
        a.view.first_parent = true;
        let shown = text(&commit_line(&a, 1));
        assert!(shown.contains("◆━┄ 0202020 +7 — "), "{shown}");
        // A search still highlights the right characters with the count added.
        a.search = Some("into".into());
        let marked: String = commit_line(&a, 1)
            .spans
            .iter()
            .filter(|s| s.style.bg == Some(Color::Yellow))
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(marked, "into");
        assert!(!text(&commit_line(&a, 0)).contains('+'), "not a merge");
    }

    #[test]
    fn merge_word_stands_apart() {
        let mut a = app();
        a.history.commits[1].summary = "Merged in feature-x (pull request #7)".into();
        let styled = |a: &App| {
            commit_line(a, 1).spans.iter().find(|s| s.content == "Merged").map(|s| s.style.fg)
        };
        assert_eq!(styled(&a), None, "only for merges");
        a.history.commits[1].merge = true;
        assert_eq!(styled(&a), Some(Some(Color::LightMagenta)));
        assert!(text(&commit_line(&a, 1)).ends_with(&a.history.line(1)), "the text is unchanged");
    }

    #[test]
    fn highlight_marks_the_matched_characters() {
        let mut a = app();
        a.match_mode.fuzzy = true;
        a.search = Some("hlab".into());
        let line = commit_line(&a, 0);
        let marked: String = line
            .spans
            .iter()
            .filter(|s| s.style.bg == Some(Color::Yellow))
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(marked, "hlab");
        assert!(text(&line).ends_with(&a.history.line(0)), "splitting keeps the text");
    }
}
