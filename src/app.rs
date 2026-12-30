//! Navigation state and vi-style key handling.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::graph;
use crate::matcher::{self, Mode};
use crate::ops::{Deletion, DiffTool};
use crate::repo::{self, History, MergeKind, RefKind, View};

/// Columns moved by one `h` or `l`.
const HSCROLL_STEP: usize = 8;

/// The keys, as the help popup lists them. An entry with no key starts a section.
pub const HELP: &[(&str, &str)] = &[
    ("", "Moving"),
    ("j k  ↓ ↑", "down, up (a count repeats: 5j)"),
    ("gg  G", "first row, last row"),
    ("{n}G  {n}gg", "row n"),
    ("gh", "the layout head (HEAD, or the commit chosen with @), centred"),
    ("Home  End", "first row, last row"),
    ("Ctrl-d  Ctrl-u", "half a page down, up"),
    ("Ctrl-f  Ctrl-b", "a page down, up (also PgDn, PgUp)"),
    ("Ctrl-e  Ctrl-y", "scroll the view a line down, up"),
    ("H  M  L", "top, middle, bottom of the screen"),
    ("zz  zt  zb", "put the cursor row at the centre, top, bottom"),
    ("h l  ← →", "scroll sideways"),
    ("0", "scroll back to the left edge"),
    ("Enter", "show the commit in the tool st chose; with commits selected: as dd, the cursor's counted in"),
    (" ", "in the view: j k, Ctrl-d Ctrl-u, Space, gg G scroll; q Esc Enter close"),
    ("m", "on a merge: only what was done by hand beyond the automatic merge (--remerge-diff)"),
    ("Delete", "delete branches and tags at the commit, here or on remotes: a checklist"),
    ("dd", "diff two selected commits, or the one selected and the cursor's; none: as Enter"),
    (" ", "from an ancestor to its descendant, else from the second selected to the first"),
    (" ", "two runs of selected rows, or one and the cursor elsewhere, one longer than a commit: as dr"),
    ("dr", "compare two ranges (git range-diff): two runs of selected rows, or one and as many rows"),
    (" ", "from the cursor down"),
    (" ", "a run is BOTTOM^..TOP, a single commit C^!; say, a branch before and after a rebase"),
    (" ", "lists the pairs: = same, ! changed, < only old, > only new; Enter: what differs, or the commit"),
    (" ", "two single commits: what differs, straight away"),
    ("", "Merges, as worked out for those on screen"),
    ("⊙", "could have been a fast-forward: the merge only shows the branch (--no-ff)"),
    ("⊕", "both sides had changes; exactly what merging them gives"),
    ("⊗", "conflicts resolved by hand, or changes of its own: m shows them"),
    ("●", "not worked out yet, or an octopus merge"),
    ("", "Selecting"),
    ("Space", "mark or unmark the commit, move down (marks keep the order they were made in)"),
    ("v", "start a range; v again marks it, from where it started"),
    ("Esc", "cancel the range, or clear the search highlight"),
    ("U", "clear all marks"),
    ("", "Copying (in tmux through its paste buffer, else OSC 52)"),
    ("yy", "the commit's hash, 10 characters"),
    ("yb", "a branch at the commit; none: the nearest on each line up from it; several: pick one"),
    ("yt", "a tag at the commit; several: pick one"),
    ("ym", "the commit's whole message"),
    ("", "Worktrees (at the commit; several: pick one)"),
    ("cc", "quit into it: the shell goes there (needs the shell function: gitnav --help)"),
    ("cn", "look at it: gitnav reloads there (its HEAD, its uncommitted changes)"),
    ("cC", "quit and run claude -r there; when claude ends, the shell is there too"),
    ("", "Search and filter"),
    ("/", "search as you type; Enter keeps the place, Esc goes back"),
    ("n  N", "next, previous match"),
    ("ff", "show only matching commits, joined to their nearest matching ancestors"),
    ("fw  fb  ft", "only commits with a worktree, a branch (local or remote), a tag: on, off"),
    (" ", "several on: commits with any of them; with ff too: those that also match"),
    ("fa", "only the head and what it reaches: on, off"),
    ("F", "clear all filters"),
    ("Ctrl-f", "in / and ff: exact match (the default) or fuzzy"),
    ("Ctrl-t", "in / and ff: ignore case or match it"),
    ("Up  Ctrl-u  Ctrl-w", "in / and ff: previous query, clear, delete a word"),
    ("", "Settings (s and a key; the status line lists them after s)"),
    ("ss", "all of them in a dialog"),
    ("so", "order: topo, date, git-topo"),
    ("sd", "deleted commits: hide, reflog, all"),
    ("st", "tool for Enter and dd: diffnav, difft, git (kept for later runs; missing: git)"),
    ("sp", "first parents only; merges show as ◆━┄ with the count they brought in: on, off"),
    ("sr", "only commits with refs, joined to their nearest such ancestors: on, off"),
    ("sw", "watch the repository for changes: on, off"),
    ("sh", "the refs hidden with x or --hide: hide, show again"),
    ("", "View"),
    ("@", "lay out around the commit as if it were HEAD; again: back to HEAD"),
    ("x", "hide the refs on the commit (or the marked ones) and what only they reach"),
    ("p", "pull: git pull --rebase --autostash; on a conflict, abort or leave the rebase"),
    ("R", "reload now"),
    ("?", "this help (j k scroll it; ?, Esc or q close it)"),
    ("q  Ctrl-c", "quit"),
];

/// Work for the event loop: things that change the repository or need the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Pull,
    AbortRebase,
    /// Show a commit's contents (`git show`).
    Show(git2::Oid),
    /// The diff between two commits, given in the order they were selected; `main.rs` picks
    /// the direction (`ops::diff_order`).
    Diff(git2::Oid, git2::Oid),
    /// The commits of one range against those of another (`git range-diff`), each range as its
    /// top and bottom commit (the same for one commit), in the order they were selected;
    /// `main.rs` picks the direction from the tops as for `Diff`.
    RangeDiff((git2::Oid, git2::Oid), (git2::Oid, git2::Oid)),
    /// What a merge has beyond the automatic merge of its parents (`git show --remerge-diff`).
    Resolution(git2::Oid),
    /// Find the branches and tags at a commit that could be deleted, and ask which.
    FindDeletables(git2::Oid),
    /// Delete what the delete dialog chose (`App::deletions`).
    Delete,
    /// Save the choices that last from one run to the next (`App::diff_tool`).
    SaveState,
    /// Copy `App::yank` to the clipboard.
    Copy,
    /// Copy a commit's whole message to the clipboard.
    CopyMessage(git2::Oid),
    /// Go to the worktree in `App::worktree` (`cc`, `cn`, `cC`).
    Worktree(Go),
}

/// What `s` and a key change, and the `ss` dialog lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Order,
    Deleted,
    Tool,
    FirstParent,
    RefsOnly,
    Watch,
    Hidden,
}

impl Setting {
    pub const ALL: [Setting; 7] = [
        Setting::Order,
        Setting::Deleted,
        Setting::Tool,
        Setting::FirstParent,
        Setting::RefsOnly,
        Setting::Watch,
        Setting::Hidden,
    ];

    /// The key after `s`, and in the dialog.
    pub fn key(self) -> char {
        match self {
            Setting::Order => 'o',
            Setting::Deleted => 'd',
            Setting::Tool => 't',
            Setting::FirstParent => 'p',
            Setting::RefsOnly => 'r',
            Setting::Watch => 'w',
            Setting::Hidden => 'h',
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Setting::Order => "order",
            Setting::Deleted => "deleted commits",
            Setting::Tool => "diff tool",
            Setting::FirstParent => "first parents only",
            Setting::RefsOnly => "refs only",
            Setting::Watch => "watch",
            Setting::Hidden => "hidden refs",
        }
    }

    fn of_key(key: char) -> Option<Setting> {
        Setting::ALL.into_iter().find(|s| s.key() == key)
    }
}

/// What to do with a worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    /// Quit, leaving the shell there (through the shell function and `$GITNAV_CD_FILE`).
    Cd,
    /// Load the history from there.
    Switch,
    /// Quit and run `claude -r` there, leaving the shell there too when it ends.
    Claude,
}

/// Which commits with refs the `fw`, `fb` and `ft` filters keep; none on: no such filter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefFilter {
    pub worktrees: bool,
    pub branches: bool,
    pub tags: bool,
}

impl RefFilter {
    pub fn any(self) -> bool {
        self.worktrees || self.branches || self.tags
    }

    /// The kinds that are on, for the status line.
    pub fn names(self) -> Vec<&'static str> {
        [(self.worktrees, "worktrees"), (self.branches, "branches"), (self.tags, "tags")]
            .into_iter()
            .filter_map(|(on, name)| on.then_some(name))
            .collect()
    }

    /// Whether a commit with these refs passes; the working tree's row counts as a worktree.
    fn keeps(self, worktree_row: bool, refs: &[repo::Decoration]) -> bool {
        (self.worktrees && worktree_row)
            || refs.iter().any(|d| match d.kind {
                RefKind::Worktree => self.worktrees,
                RefKind::Local | RefKind::Remote => self.branches,
                RefKind::Head => self.branches && d.full.is_some(),
                RefKind::Tag => self.tags,
                RefKind::Other => false,
            })
    }
}

/// A short list to choose one entry from: what to copy (`yb`, `yt`) or which worktree to go
/// to (`cc`, `cn`, `cC`), with several at hand.
pub struct Pick {
    pub title: String,
    /// The text to copy or the worktree's path, and a note (for copying: where it was found,
    /// empty at the cursor's commit).
    pub items: Vec<(String, String)>,
    pub cursor: usize,
    /// None: copy the chosen text.
    pub go: Option<Go>,
}

/// The checklist of branches and tags to delete at a commit.
pub struct DeleteDialog {
    /// The commit's short hash, for the title.
    pub short: String,
    /// What can be deleted, why to think twice (if anything), and whether it is ticked.
    pub entries: Vec<(Deletion, Option<String>, bool)>,
    /// What cannot be deleted, or could not be checked.
    pub notes: Vec<String>,
    pub cursor: usize,
    /// Enter was pressed with worktrees ticked: asking whether to delete them too.
    pub confirm: bool,
}

impl DeleteDialog {
    pub fn new(short: String, found: crate::ops::Deletables) -> Self {
        let entries = found.entries.into_iter().map(|(d, w)| (d, w, false)).collect();
        DeleteDialog { short, entries, notes: found.notes, cursor: 0, confirm: false }
    }

    /// The ticked entries, worktrees first: a branch checked out in one goes only after it.
    pub fn chosen(&self) -> Vec<Deletion> {
        let mut chosen: Vec<Deletion> = self.entries.iter().filter(|e| e.2).map(|e| e.0.clone()).collect();
        chosen.sort_by_key(|d| !d.is_worktree());
        chosen
    }

    /// Ticks or unticks entry `i`. A branch checked out in a worktree cannot go without it:
    /// ticking the branch ticks the worktree, and unticking the worktree unticks the branch.
    fn toggle(&mut self, i: usize) {
        let Some(entry) = self.entries.get_mut(i) else { return };
        entry.2 = !entry.2;
        let (what, ticked) = (entry.0.clone(), entry.2);
        for other in &mut self.entries {
            match (&what, &other.0) {
                (Deletion::LocalBranch(b), Deletion::Worktree { branch: Some(w), .. }) if ticked && b == w => other.2 = true,
                (Deletion::Worktree { branch: Some(w), .. }, Deletion::LocalBranch(b)) if !ticked && b == w => other.2 = false,
                _ => {}
            }
        }
    }
}

/// A scrollable text view over the graph, such as a commit's `git show`.
pub struct Pager {
    pub title: String,
    pub lines: Vec<ratatui::text::Line<'static>>,
    pub scroll: usize,
    pub hscroll: usize,
    /// `g` was pressed: a second `g` goes to the top.
    pending_g: bool,
}

impl Pager {
    pub fn new(title: String, lines: Vec<ratatui::text::Line<'static>>) -> Self {
        Pager { title, lines, scroll: 0, hscroll: 0, pending_g: false }
    }

    /// Keeps the scroll position within the text for a view `height` lines tall.
    pub fn clamp(&mut self, height: usize) {
        self.scroll = self.scroll.min(self.lines.len().saturating_sub(height.max(1)));
    }
}

/// `dr` over ranges: the pairs `git range-diff` found, one line each, over the graph like the
/// pager; Enter shows a pair.
pub struct RangeList {
    pub title: String,
    pub pairs: Vec<crate::ops::RangePair>,
    pub cursor: usize,
    /// First pair on screen, kept so that the cursor stays in view.
    pub offset: usize,
}

impl RangeList {
    pub fn new(title: String, pairs: Vec<crate::ops::RangePair>) -> Self {
        RangeList { title, pairs, cursor: 0, offset: 0 }
    }

    /// Scrolls so that the cursor is in a view `height` lines tall.
    pub fn clamp(&mut self, height: usize) {
        let height = height.max(1);
        self.offset = self.offset.min(self.cursor).max((self.cursor + 1).saturating_sub(height));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptKind {
    Search,
    Filter,
}

/// The query line at the bottom while `/` or `f` is being typed.
pub struct Prompt {
    pub kind: PromptKind,
    pub input: String,
    /// What Esc goes back to: the query that was active, and the cursor and scroll position.
    before: (Option<String>, usize, usize),
}

/// A popup that asks for one of its choices, or just shows something (`Esc` closes it).
pub struct Dialog {
    pub title: String,
    pub lines: Vec<String>,
    /// Key, what it does, and the command it runs (none: just close).
    pub choices: Vec<(char, &'static str, Option<Command>)>,
}

/// The rows drawn straight down the left: the head's first-parent line, and above the head,
/// if commits leading to it are newer than it, the line from the newest of them (the topmost
/// among equals) down to the head, by first parents where they lead there.
fn spine(commits: &[repo::Commit], head: usize) -> Vec<usize> {
    // Which rows lead to the head. Children come before parents, so one pass upwards does.
    let mut reaches = vec![false; head + 1];
    reaches[head] = true;
    for r in (0..head).rev() {
        reaches[r] = commits[r].parents.iter().any(|&p| p <= head && reaches[p]);
    }
    let newest = (0..head).rev().filter(|&r| reaches[r]).max_by_key(|&r| commits[r].time);
    let mut row = match newest {
        Some(r) if commits[r].time > commits[head].time => r,
        _ => head,
    };
    let mut spine = Vec::new();
    while row != head {
        spine.push(row);
        row = *commits[row].parents.iter().find(|&&p| p <= head && reaches[p]).unwrap();
    }
    let mut next = Some(head);
    while let Some(r) = next {
        spine.push(r);
        next = commits[r].parents.first().copied();
    }
    spine
}

pub struct App {
    pub history: History,
    pub graph: Vec<graph::Row>,
    /// The row laid out as the head: `view.head` if it is shown, else HEAD's.
    pub head_row: Option<usize>,
    pub cursor: usize,
    /// First visible row.
    pub offset: usize,
    /// Columns scrolled off to the left.
    pub hscroll: usize,
    /// Visible lines, as of the last draw; a row can take more than one.
    pub height: usize,
    /// The window's width, as of the last draw.
    pub width: usize,
    /// Marked rows, in the order they were marked.
    pub marks: Vec<usize>,
    /// Where visual mode started, while it is active.
    pub visual: Option<usize>,
    pub count: Option<usize>,
    /// First key of a two-key command (`g`, `z`, `s`).
    pub prefix: Option<char>,
    /// Row order and which deleted commits to show; changing it needs a reload.
    pub view: View,
    /// Whether the event loop polls the repository for changes and reloads.
    pub watch: bool,
    /// Time between checks while watching.
    pub interval: std::time::Duration,
    /// Set by a key that needs the history loaded again; the event loop does the loading.
    pub reload: bool,
    /// A note for the status line, cleared by the next key.
    pub message: Option<String>,
    pub dialog: Option<Dialog>,
    /// Set by a key or dialog choice; the event loop runs it.
    pub command: Option<Command>,
    pub prompt: Option<Prompt>,
    /// The active search, for `n`/`N` and the highlight.
    pub search: Option<String>,
    /// Rows the search matches.
    pub search_hits: usize,
    /// The active filter; `history` then holds only matching commits, `base` all of them.
    pub filter: Option<String>,
    /// Show only the layout head and what it reaches (`fa`).
    pub head_only: bool,
    base: Option<History>,
    pub match_mode: Mode,
    /// The last query confirmed in each prompt, for Up.
    last_query: [String; 2],
    /// Go to the head after the next reload (set by `@`), as at startup.
    pub head_to_top: bool,
    /// Centre the cursor row once the screen height is known.
    center_cursor: bool,
    /// The help popup's scroll position, while it is open.
    pub help: Option<usize>,
    /// The settings dialog's cursor, while it is open (`ss`).
    pub settings: Option<usize>,
    /// A commit's contents shown over the graph (Enter).
    pub pager: Option<Pager>,
    /// The pairs of a range-diff (`dr` over ranges), under the pager.
    pub ranges: Option<RangeList>,
    /// The delete checklist (Delete).
    pub delete: Option<DeleteDialog>,
    /// What the delete checklist chose, for `Command::Delete`.
    pub deletions: Vec<Deletion>,
    /// The list to pick what to copy from (`yb`, `yt`).
    pub pick: Option<Pick>,
    /// What `Command::Copy` copies, and a note for the status line on where it came from.
    pub yank: Option<(String, String)>,
    /// The worktree `Command::Worktree` goes to.
    pub worktree: Option<std::path::PathBuf>,
    /// The `fw`, `fb` and `ft` filters.
    pub ref_filter: RefFilter,
    /// Run `claude -r` here once the TUI is gone (`cC`).
    pub claude_in: Option<std::path::PathBuf>,
    /// What `dd` shows a diff with.
    pub diff_tool: DiffTool,
    /// What each merge did, as far as worked out; kept across reloads (it never changes).
    pub merge_kinds: std::collections::HashMap<git2::Oid, MergeKind>,
    /// Merges handed to the event loop to work out, not yet answered.
    merges_asked: std::collections::HashSet<git2::Oid>,
    pub quit: bool,
}

impl App {
    pub fn new(history: History, view: View) -> Self {
        let mut app = App {
            history,
            graph: Vec::new(),
            head_row: None,
            cursor: 0,
            offset: 0,
            hscroll: 0,
            height: 1,
            width: 80,
            marks: Vec::new(),
            visual: None,
            count: None,
            prefix: None,
            view,
            watch: false,
            interval: std::time::Duration::from_secs(5),
            reload: false,
            message: None,
            dialog: None,
            command: None,
            head_to_top: false,
            center_cursor: false,
            prompt: None,
            search: None,
            search_hits: 0,
            filter: None,
            head_only: false,
            base: None,
            match_mode: Mode::default(),
            last_query: Default::default(),
            help: None,
            settings: None,
            pager: None,
            ranges: None,
            delete: None,
            deletions: Vec::new(),
            pick: None,
            yank: None,
            worktree: None,
            ref_filter: RefFilter::default(),
            claude_in: None,
            diff_tool: DiffTool::default(),
            merge_kinds: Default::default(),
            merges_asked: Default::default(),
            quit: false,
        };
        app.relayout();
        app.go_to_head();
        app
    }

    /// Puts the cursor on the layout head, or on the working tree's row when that sits on it.
    /// With nothing newer above it, that row is the top one; otherwise it is centred, so the
    /// newer commits above it are in view as well.
    fn go_to_head(&mut self) {
        let Some(head) = self.head_row else { return };
        let commits = &self.history.commits;
        let worktree = (0..head).find(|&r| commits[r].is_worktree() && commits[r].parents.contains(&head));
        let start = worktree.unwrap_or(head);
        self.cursor = start;
        if (0..start).any(|r| commits[r].time > commits[start].time) {
            self.center_cursor = true;
        } else {
            self.offset = start;
        }
    }

    /// Called with the screen height known: centres the cursor if that is pending, then
    /// keeps it in view.
    pub fn settle(&mut self) {
        if std::mem::take(&mut self.center_cursor) {
            self.offset = self.top_for(self.cursor, self.height / 2);
        }
        self.clamp();
    }

    /// Lays out the graph again, with the head's line as the spine on the left.
    pub fn relayout(&mut self) {
        let commits = &self.history.commits;
        let chosen = self.view.head.and_then(|h| commits.iter().position(|c| c.oid == h));
        self.head_row = chosen.or(self.history.head);
        let spine = self.head_row.map_or_else(Vec::new, |h| spine(commits, h));
        // The head and everything it reaches are drawn heavy.
        let mut heavy = vec![false; commits.len()];
        let mut todo: Vec<usize> = self.head_row.into_iter().collect();
        while let Some(r) = todo.pop() {
            if !std::mem::replace(&mut heavy[r], true) {
                todo.extend(&commits[r].parents);
            }
        }
        self.graph = graph::layout(commits.iter().map(|c| c.parents.as_slice()), &spine, &heavy);
    }

    pub fn replace(&mut self, history: History) {
        self.swap_rows(|app| {
            app.base = None;
            app.history = history;
            app.apply_filter();
        });
    }

    /// Runs `change`, which replaces the rows, then lays them out again and puts the cursor,
    /// marks and visual anchor back on the same commits.
    fn swap_rows(&mut self, change: impl FnOnce(&mut App)) {
        let oid = |row: usize| self.history.commits.get(row).map(|c| c.oid);
        let cursor = oid(self.cursor);
        let screen_row = self.cursor.saturating_sub(self.offset);
        let marks: Vec<_> = self.marks.iter().filter_map(|&r| oid(r)).collect();
        let anchor = self.visual.and_then(oid);

        change(self);
        let rows: std::collections::HashMap<git2::Oid, usize> =
            self.history.commits.iter().enumerate().map(|(r, c)| (c.oid, r)).collect();
        self.relayout();
        self.count_hits();
        if let Some(&row) = cursor.and_then(|o| rows.get(&o)) {
            self.cursor = row;
            if self.offset > 0 {
                self.offset = row.saturating_sub(screen_row);
            }
        }
        if std::mem::take(&mut self.head_to_top) {
            self.go_to_head();
        }
        self.marks = marks.iter().filter_map(|o| rows.get(o).copied()).collect();
        if self.visual.is_some() {
            self.visual = Some(anchor.and_then(|o| rows.get(&o).copied()).unwrap_or(self.cursor));
        }
        self.clamp();
    }

    pub fn len(&self) -> usize {
        self.history.commits.len()
    }

    fn last(&self) -> usize {
        self.len().saturating_sub(1)
    }

    /// The screen lines a row takes: its commit's, and the connector lines under it.
    fn lines_of(&self, row: usize) -> usize {
        1 + self.graph.get(row).map_or(0, |r| r.below.len())
    }

    /// How many rows from `top` on have their commit's line on the screen.
    fn shown_from(&self, top: usize) -> usize {
        let (mut used, mut rows) = (0, 0);
        while top + rows < self.len() && used < self.height.max(1) {
            used += self.lines_of(top + rows);
            rows += 1;
        }
        rows
    }

    /// The top row that puts `row`'s commit line as far down as screen line `line` goes.
    fn top_for(&self, row: usize, line: usize) -> usize {
        let (mut top, mut used) = (row, 0);
        while top > 0 && used + self.lines_of(top - 1) <= line {
            top -= 1;
            used += self.lines_of(top);
        }
        top
    }

    /// The last row whose commit's line is on the screen.
    fn bottom(&self) -> usize {
        (self.offset + self.shown_from(self.offset).max(1) - 1).min(self.last())
    }

    /// The merges on screen not worked out yet and not asked for; they count as asked from now.
    pub fn merges_to_classify(&mut self) -> Vec<git2::Oid> {
        let rows = self.offset..(self.offset + self.shown_from(self.offset)).min(self.len());
        let mut new = Vec::new();
        for c in &self.history.commits[rows] {
            if c.merge && !self.merge_kinds.contains_key(&c.oid) && self.merges_asked.insert(c.oid) {
                new.push(c.oid);
            }
        }
        new
    }

    /// Records what a merge did.
    pub fn merge_classified(&mut self, oid: git2::Oid, kind: MergeKind) {
        self.merges_asked.remove(&oid);
        self.merge_kinds.insert(oid, kind);
    }

    /// Whether merges are being worked out.
    pub fn classifying(&self) -> bool {
        !self.merges_asked.is_empty()
    }

    /// Whether a row shows as selected: marked, or inside the visual range.
    pub fn is_selected(&self, row: usize) -> bool {
        self.marks.contains(&row)
            || self.visual.is_some_and(|a| (a.min(self.cursor)..=a.max(self.cursor)).contains(&row))
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        self.message = None;
        if let Some(dialog) = &self.dialog {
            // A dialog takes all keys until a choice or Esc closes it.
            if key.code == KeyCode::Esc {
                self.dialog = None;
            } else if let KeyCode::Char(c) = key.code
                && let Some(&(_, _, command)) = dialog.choices.iter().find(|(k, _, _)| *k == c)
            {
                self.command = command;
                self.dialog = None;
            }
            return;
        }
        if let Some(mut dialog) = self.delete.take() {
            if self.delete_key(&mut dialog, key) {
                self.delete = Some(dialog);
            }
            return;
        }
        if let Some(mut pick) = self.pick.take() {
            if self.pick_key(&mut pick, key) {
                self.pick = Some(pick);
            }
            return;
        }
        if let Some(mut pager) = self.pager.take() {
            if self.pager_key(&mut pager, key) {
                self.pager = Some(pager);
            }
            return;
        }
        if let Some(cursor) = self.settings {
            self.settings = self.settings_key(cursor, key);
            return;
        }
        if let Some(mut list) = self.ranges.take() {
            if self.ranges_key(&mut list, key) {
                self.ranges = Some(list);
            }
            return;
        }
        if let Some(scroll) = self.help {
            // The popup takes all keys until it is closed.
            self.help = match key.code {
                KeyCode::Char('?' | 'q') | KeyCode::Esc => None,
                KeyCode::Char('j') | KeyCode::Down => Some(scroll + 1),
                KeyCode::Char('k') | KeyCode::Up => Some(scroll.saturating_sub(1)),
                _ => Some(scroll),
            };
            return;
        }
        if let Some(prompt) = self.prompt.take() {
            self.prompt_key(prompt, key);
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if let KeyCode::Char(d @ '0'..='9') = key.code
            && !ctrl
            && self.prefix.is_none()
            && (d != '0' || self.count.is_some())
        {
            let d = d.to_digit(10).unwrap() as usize;
            self.count = Some(self.count.unwrap_or(0).saturating_mul(10).saturating_add(d));
            return;
        }
        let count = self.count.take();
        let n = count.unwrap_or(1);
        let prefix = self.prefix.take();
        let page = self.shown_from(self.offset).max(1);

        match (prefix, key.code, ctrl) {
            (Some('g'), KeyCode::Char('g'), false) => self.cursor = count.map_or(0, |c| c - 1),
            (Some('g'), KeyCode::Char('h'), false) => match self.head_row {
                Some(head) => {
                    self.cursor = head;
                    self.center_cursor = true;
                }
                None => self.message = Some("the head is not shown".into()),
            },
            (Some('z'), KeyCode::Char('z'), false) => {
                self.offset = self.top_for(self.cursor, self.height / 2)
            }
            (Some('z'), KeyCode::Char('t'), false) => self.offset = self.cursor,
            (Some('z'), KeyCode::Char('b'), false) => {
                self.offset = self.top_for(self.cursor, self.height.saturating_sub(1))
            }
            (Some('s'), KeyCode::Char('s'), false) => self.settings = Some(0),
            (Some('s'), KeyCode::Char(k), false) if let Some(setting) = Setting::of_key(k) => self.change(setting),
            (Some('c'), KeyCode::Char(k @ ('c' | 'n' | 'C')), false) => {
                let go = match k {
                    'c' => Go::Cd,
                    'n' => Go::Switch,
                    _ => Go::Claude,
                };
                self.worktree_at(go);
            }
            (Some('f'), KeyCode::Char('f'), false) => {
                self.open_prompt(PromptKind::Filter, self.filter.clone().unwrap_or_default())
            }
            (Some('f'), KeyCode::Char('a'), false) => {
                self.head_only = !self.head_only;
                self.swap_rows(App::apply_filter);
                if self.head_only && self.head_row.is_some() {
                    self.message = Some(format!("{} commits in the head's history", self.len()));
                }
            }
            (Some('f'), KeyCode::Char(k @ ('w' | 'b' | 't')), false) => {
                let f = &mut self.ref_filter;
                let on = match k {
                    'w' => &mut f.worktrees,
                    'b' => &mut f.branches,
                    _ => &mut f.tags,
                };
                *on = !*on;
                self.swap_rows(App::apply_filter);
            }
            (Some('y'), KeyCode::Char('y'), false) => match self.history.commits.get(self.cursor) {
                Some(c) if c.is_worktree() => self.message = Some("the working tree has no hash".into()),
                Some(c) => self.copy(c.oid.to_string()[..10].to_string(), String::new()),
                None => {}
            },
            (Some('y'), KeyCode::Char('m'), false) => match self.history.commits.get(self.cursor) {
                Some(c) if c.is_worktree() => self.message = Some("the working tree has no message".into()),
                Some(c) => self.command = Some(Command::CopyMessage(c.oid)),
                None => {}
            },
            (Some('y'), KeyCode::Char('b'), false) => {
                let found = self.branches_for(self.cursor);
                self.copy_one_of("branch", found);
            }
            (Some('y'), KeyCode::Char('t'), false) => {
                let found = self.names_at(self.cursor, RefKind::Tag).into_iter().map(|t| (t, String::new())).collect();
                self.copy_one_of("tag", found);
            }
            (Some('d'), KeyCode::Char('d'), false) => match self.selected_runs(true) {
                runs if runs.len() == 2 && runs.iter().any(|r| r.len() > 1) => self.range_diff_of(&runs),
                _ => self.diff_selected(false),
            },
            (Some('d'), KeyCode::Char('r'), false) => self.range_diff_selected(),
            (Some(_), _, _) => {}

            (None, KeyCode::Char(c @ ('g' | 'z' | 's' | 'y' | 'c' | 'f' | 'd')), false) => {
                self.prefix = Some(c);
                self.count = count;
            }
            (None, KeyCode::Char('c'), true) | (None, KeyCode::Char('q'), false) => {
                self.quit = true
            }
            (None, KeyCode::Char('j') | KeyCode::Down, false) => self.cursor += n,
            (None, KeyCode::Char('k') | KeyCode::Up, false) => {
                self.cursor = self.cursor.saturating_sub(n)
            }
            (None, KeyCode::Char('G'), false) => self.cursor = count.map_or(self.last(), |c| c - 1),
            (None, KeyCode::Home, false) => self.cursor = 0,
            (None, KeyCode::End, false) => self.cursor = self.last(),
            (None, KeyCode::Char('d'), true) => self.scroll_both(page / 2, true),
            (None, KeyCode::Char('u'), true) => self.scroll_both(page / 2, false),
            (None, KeyCode::Char('f'), true) | (None, KeyCode::PageDown, false) => {
                for _ in 0..n {
                    self.offset += self.shown_from(self.offset).max(1);
                }
                self.offset = self.offset.min(self.max_offset());
                self.cursor = self.cursor.max(self.offset);
            }
            (None, KeyCode::Char('b'), true) | (None, KeyCode::PageUp, false) => {
                for _ in 0..n {
                    // The row above the view goes to the bottom.
                    self.offset = self.top_for(self.offset.saturating_sub(1), self.height.saturating_sub(1));
                }
                self.cursor = self.cursor.min(self.bottom());
            }
            (None, KeyCode::Char('e'), true) => {
                self.offset = (self.offset + n).min(self.max_offset());
                self.cursor = self.cursor.max(self.offset);
            }
            (None, KeyCode::Char('y'), true) => {
                self.offset = self.offset.saturating_sub(n);
                self.cursor = self.cursor.min(self.bottom());
            }
            (None, KeyCode::Char('H'), false) => self.cursor = self.offset + n - 1,
            (None, KeyCode::Char('L'), false) => {
                self.cursor = self.bottom().saturating_sub(n - 1).max(self.offset);
            }
            (None, KeyCode::Char('M'), false) => {
                self.cursor = self.offset + self.shown_from(self.offset).saturating_sub(1) / 2;
            }
            (None, KeyCode::Char('h') | KeyCode::Left, false) => {
                self.hscroll = self.hscroll.saturating_sub(HSCROLL_STEP * n)
            }
            (None, KeyCode::Char('l') | KeyCode::Right, false) => self.hscroll += HSCROLL_STEP * n,
            (None, KeyCode::Char('0'), false) => self.hscroll = 0,
            (None, KeyCode::Char(' '), false) => {
                for _ in 0..n {
                    if self.cursor >= self.len() {
                        break;
                    }
                    match self.marks.iter().position(|&r| r == self.cursor) {
                        Some(i) => _ = self.marks.remove(i),
                        None => self.marks.push(self.cursor),
                    }
                    self.cursor += 1;
                }
                self.cursor = self.cursor.min(self.last());
            }
            (None, KeyCode::Char('v'), false) => match self.visual.take() {
                Some(anchor) => {
                    for row in self.visual_rows(anchor) {
                        if !self.marks.contains(&row) {
                            self.marks.push(row);
                        }
                    }
                }
                None if self.len() > 0 => self.visual = Some(self.cursor),
                None => {}
            },
            (None, KeyCode::Esc, false) => {
                if self.visual.take().is_none() {
                    self.search = None;
                }
            }
            (None, KeyCode::Char('/'), false) => self.open_prompt(PromptKind::Search, String::new()),
            (None, KeyCode::Char('F'), false) => {
                let had = self.filter.take().is_some() || self.ref_filter.any() || self.head_only;
                self.ref_filter = RefFilter::default();
                self.head_only = false;
                if had {
                    self.swap_rows(App::apply_filter);
                }
            }
            (None, KeyCode::Char('n'), false) => self.next_match(true),
            (None, KeyCode::Char('N'), false) => self.next_match(false),
            (None, KeyCode::Char('U'), false) => self.marks.clear(),
            (None, KeyCode::Char('R'), false) => self.reload = true,
            (None, KeyCode::Char('@'), false) => self.set_head(),
            (None, KeyCode::Char('p'), false) => self.command = Some(Command::Pull),
            (None, KeyCode::Delete, false) => match self.history.commits.get(self.cursor) {
                Some(c) if c.is_worktree() => self.message = Some("the working tree has no branches or tags".into()),
                Some(c) => self.command = Some(Command::FindDeletables(c.oid)),
                None => {}
            },
            (None, KeyCode::Enter, false) => self.diff_selected(true),
            (None, KeyCode::Char('?'), false) => self.help = Some(0),
            (None, KeyCode::Char('x'), false) => self.hide_selected_refs(),
            (None, KeyCode::Char('m'), false) => match self.history.commits.get(self.cursor) {
                Some(c) if c.merge => self.command = Some(Command::Resolution(c.oid)),
                Some(_) => self.message = Some("m: not a merge".into()),
                None => {}
            },
            _ => {}
        }
        self.clamp();
    }

    /// A setting's value as the status line and the dialog show it.
    pub fn setting(&self, setting: Setting) -> String {
        let on_off = |on: bool| if on { "on" } else { "off" }.to_string();
        match setting {
            Setting::Order => self.view.order.name().into(),
            Setting::Deleted => self.view.deleted.name().into(),
            Setting::Tool => self.diff_tool.name().into(),
            Setting::FirstParent => on_off(self.view.first_parent),
            Setting::RefsOnly => on_off(self.view.refs_only),
            Setting::Watch if self.watch => format!("every {}s", self.interval.as_secs()),
            Setting::Watch => "off".into(),
            Setting::Hidden => {
                let what = if self.view.hiding { "hide" } else { "show" };
                match self.view.hide.len() {
                    0 => format!("{what} (none set)"),
                    n => format!("{what} ({n})"),
                }
            }
        }
    }

    /// Moves a setting to its next value; those that change what is loaded reload.
    fn change(&mut self, setting: Setting) {
        let view = &mut self.view;
        match setting {
            Setting::Order => view.order = view.order.next(),
            Setting::Deleted => view.deleted = view.deleted.next(),
            Setting::FirstParent => view.first_parent = !view.first_parent,
            Setting::RefsOnly => view.refs_only = !view.refs_only,
            Setting::Hidden => view.hiding = !view.hiding,
            Setting::Tool => {
                self.diff_tool = self.diff_tool.next();
                self.command = Some(Command::SaveState);
                return;
            }
            Setting::Watch => {
                self.watch = !self.watch;
                return;
            }
        }
        self.reload = true;
    }

    /// A key while the settings dialog is open, its cursor on `cursor`; the cursor after it,
    /// none when it closes. A setting's own key changes it, as `s` and the key does.
    fn settings_key(&mut self, cursor: usize, key: KeyEvent) -> Option<usize> {
        let last = Setting::ALL.len() - 1;
        match key.code {
            KeyCode::Char('q' | 's') | KeyCode::Esc => return None,
            KeyCode::Char('j') | KeyCode::Down => return Some((cursor + 1).min(last)),
            KeyCode::Char('k') | KeyCode::Up => return Some(cursor.saturating_sub(1)),
            KeyCode::Char('g') | KeyCode::Home => return Some(0),
            KeyCode::Char('G') | KeyCode::End => return Some(last),
            KeyCode::Enter | KeyCode::Char(' ' | 'l') | KeyCode::Right => self.change(Setting::ALL[cursor]),
            KeyCode::Char(k) => {
                if let Some(i) = Setting::ALL.iter().position(|s| s.key() == k) {
                    self.change(Setting::ALL[i]);
                    return Some(i);
                }
            }
            _ => {}
        }
        Some(cursor)
    }

    /// A key while the range-diff list is open; false when it closes. Enter shows the pair
    /// under the cursor: what differs for `!`, the commit for one on one side only.
    fn ranges_key(&mut self, list: &mut RangeList, key: KeyEvent) -> bool {
        let last = list.pairs.len().saturating_sub(1);
        let page = self.height.max(2);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return false,
            KeyCode::Char('d') if ctrl => list.cursor = (list.cursor + page / 2).min(last),
            KeyCode::Char('u') if ctrl => list.cursor = list.cursor.saturating_sub(page / 2),
            KeyCode::Char('j') | KeyCode::Down => list.cursor = (list.cursor + 1).min(last),
            KeyCode::Char('k') | KeyCode::Up => list.cursor = list.cursor.saturating_sub(1),
            KeyCode::Char('g') | KeyCode::Home => list.cursor = 0,
            KeyCode::Char('G') | KeyCode::End => list.cursor = last,
            KeyCode::Enter | KeyCode::Char('l') => {
                let Some(pair) = list.pairs.get(list.cursor) else { return true };
                match (pair.mark, &pair.old, &pair.new) {
                    ('!', Some(old), Some(new)) => {
                        let title = format!("git range-diff {}: {} ! {}: {}", old.number, repo::short(old.oid), new.number, repo::short(new.oid));
                        self.pager = Some(Pager::new(title, crate::ansi::to_lines(&pair.text)));
                    }
                    ('=', _, _) => self.message = Some("the same change in both ranges".into()),
                    (_, Some(one), None) | (_, None, Some(one)) => self.command = Some(Command::Show(one.oid)),
                    _ => {}
                }
            }
            _ => {}
        }
        true
    }

    /// A key while the delete checklist is open; false when it closes. Enter with something
    /// ticked hands the ticked entries to `Command::Delete`.
    fn delete_key(&mut self, d: &mut DeleteDialog, key: KeyEvent) -> bool {
        if d.confirm {
            // Deleting worktrees: y, or Y when one has uncommitted changes, so that a y typed
            // by habit cannot lose them.
            let chosen = d.chosen();
            let risky = chosen.iter().any(Deletion::loses_changes);
            match key.code {
                KeyCode::Char('Y') | KeyCode::Char('y') if !risky || key.code == KeyCode::Char('Y') => {
                    self.deletions = chosen;
                    self.command = Some(Command::Delete);
                    return false;
                }
                KeyCode::Char('y') => self.message = Some("uncommitted changes would be lost: Y (shift) deletes anyway".into()),
                KeyCode::Char('n' | 'q') | KeyCode::Esc => d.confirm = false,
                _ => {}
            }
            return true;
        }
        let last = d.entries.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return false,
            KeyCode::Char('j') | KeyCode::Down => d.cursor = (d.cursor + 1).min(last),
            KeyCode::Char('k') | KeyCode::Up => d.cursor = d.cursor.saturating_sub(1),
            KeyCode::Char(' ') => d.toggle(d.cursor),
            KeyCode::Char('a') => {
                let all = d.entries.iter().all(|e| e.2);
                d.entries.iter_mut().for_each(|e| e.2 = !all);
            }
            KeyCode::Enter => {
                let chosen = d.chosen();
                if chosen.is_empty() {
                    self.message = Some("nothing ticked: Space ticks, Esc cancels".into());
                    return true;
                }
                if chosen.iter().any(Deletion::is_worktree) {
                    d.confirm = true;
                    return true;
                }
                self.deletions = chosen;
                self.command = Some(Command::Delete);
                return false;
            }
            _ => {}
        }
        true
    }

    /// `cc`, `cn`, `cC`: the worktrees at the cursor's commit (the shown one on the working
    /// tree's row); with several, a list to pick from.
    fn worktree_at(&mut self, go: Go) {
        let Some(c) = self.history.commits.get(self.cursor) else { return };
        let found: Vec<(String, String)> = self
            .history
            .worktrees
            .iter()
            .filter(|w| if c.is_worktree() { w.current } else { w.head == c.oid })
            .map(|w| {
                let branch = w.branch.as_deref().map_or("detached", repo::short_ref);
                let note = if w.current { format!("{branch}, shown now") } else { branch.to_string() };
                (w.path.display().to_string(), note)
            })
            .collect();
        match found.len() {
            0 => self.message = Some(format!("no worktree at {}", c.short_id())),
            1 => self.go_to(go, found[0].0.clone().into()),
            _ => self.pick = Some(Pick { title: "Which worktree?".into(), items: found, cursor: 0, go: Some(go) }),
        }
    }

    fn go_to(&mut self, go: Go, path: std::path::PathBuf) {
        self.worktree = Some(path);
        self.command = Some(Command::Worktree(go));
    }

    /// Hands `text` to the event loop to copy; `note` says where it was found, if not at the
    /// cursor's commit.
    fn copy(&mut self, text: String, note: String) {
        self.yank = Some((text, note));
        self.command = Some(Command::Copy);
    }

    /// Copies the one entry found, or opens the list to pick one from.
    fn copy_one_of(&mut self, what: &str, mut found: Vec<(String, String)>) {
        match found.len() {
            0 => self.message = Some(format!("no {what} here")),
            1 => {
                let (text, note) = found.remove(0);
                self.copy(text, note);
            }
            _ => self.pick = Some(Pick { title: format!("Copy which {what}?"), items: found, cursor: 0, go: None }),
        }
    }

    /// The names of the branches (`RefKind::Local`, remote ones without the remote, the one
    /// HEAD is on) or tags at a row, each once, `origin/HEAD` and the like left out.
    fn names_at(&self, row: usize, kind: RefKind) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for d in self.history.decorations.get(&row).into_iter().flatten() {
            let Some(full) = d.full.as_deref() else { continue };
            let name = match (kind, d.kind) {
                (RefKind::Local, RefKind::Head | RefKind::Local) => full.strip_prefix("refs/heads/"),
                (RefKind::Local, RefKind::Remote) => full
                    .strip_prefix("refs/remotes/")
                    .and_then(|r| r.split_once('/'))
                    .map(|(_, branch)| branch)
                    .filter(|&branch| branch != "HEAD"),
                (RefKind::Tag, RefKind::Tag) => full.strip_prefix("refs/tags/"),
                _ => None,
            };
            if let Some(name) = name
                && !names.iter().any(|n| n == name)
            {
                names.push(name.to_string());
            }
        }
        names
    }

    /// The branches for `yb`: those at the row (at HEAD for the working tree's row), else the
    /// first ones met going up each line from it through its descendants, nearest first, each
    /// with where it was found.
    fn branches_for(&self, row: usize) -> Vec<(String, String)> {
        let commits = &self.history.commits;
        let Some(c) = commits.get(row) else { return Vec::new() };
        let start = match c.parents.first() {
            Some(&head) if c.is_worktree() => head,
            _ => row,
        };
        let here = self.names_at(start, RefKind::Local);
        if !here.is_empty() {
            return here.into_iter().map(|n| (n, String::new())).collect();
        }
        // Children come before parents, so one pass upwards visits every descendant after
        // its parents. `up[r]`: commits from the start along the shortest way, for rows the
        // walk goes on through (a row with a branch ends its line).
        let mut up: Vec<Option<usize>> = vec![None; start + 1];
        up[start] = Some(0);
        let mut found: Vec<(usize, usize, Vec<String>)> = Vec::new();
        for r in (0..start).rev() {
            let Some(d) = commits[r].parents.iter().filter_map(|&p| up.get(p).copied().flatten()).min() else { continue };
            let names = self.names_at(r, RefKind::Local);
            if names.is_empty() {
                up[r] = Some(d + 1);
            } else {
                found.push((d + 1, r, names));
            }
        }
        found.sort_by_key(|&(d, r, _)| (d, r));
        let mut out: Vec<(String, String)> = Vec::new();
        for (d, r, names) in found {
            let note = format!("at {}, {d} up", commits[r].short_id());
            for name in names {
                if !out.iter().any(|(n, _)| *n == name) {
                    out.push((name, note.clone()));
                }
            }
        }
        out
    }

    /// A key while the copy list is open; false when it closes.
    fn pick_key(&mut self, p: &mut Pick, key: KeyEvent) -> bool {
        let chosen = match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return false,
            KeyCode::Char('j') | KeyCode::Down => {
                p.cursor = (p.cursor + 1).min(p.items.len().saturating_sub(1));
                return true;
            }
            KeyCode::Char('k') | KeyCode::Up => {
                p.cursor = p.cursor.saturating_sub(1);
                return true;
            }
            KeyCode::Enter | KeyCode::Char('y') => p.cursor,
            KeyCode::Char(d @ '1'..='9') => d as usize - '1' as usize,
            _ => return true,
        };
        match (p.items.get(chosen), p.go) {
            (Some((text, note)), None) => {
                self.copy(text.clone(), note.clone());
                false
            }
            (Some((path, _)), Some(go)) => {
                self.go_to(go, path.into());
                false
            }
            (None, _) => true,
        }
    }

    /// A key while the pager is open; false when it closes the pager.
    fn pager_key(&mut self, p: &mut Pager, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.height.max(1);
        let g = std::mem::take(&mut p.pending_g);
        match (key.code, ctrl) {
            (KeyCode::Char('q') | KeyCode::Esc | KeyCode::Enter, false) => return false,
            (KeyCode::Char('c'), true) => {
                self.quit = true;
                return false;
            }
            (KeyCode::Char('j') | KeyCode::Down, false) | (KeyCode::Char('e'), true) => p.scroll += 1,
            (KeyCode::Char('k') | KeyCode::Up, false) | (KeyCode::Char('y'), true) => {
                p.scroll = p.scroll.saturating_sub(1)
            }
            (KeyCode::Char('d'), true) => p.scroll += page / 2,
            (KeyCode::Char('u'), true) => p.scroll = p.scroll.saturating_sub(page / 2),
            (KeyCode::Char('f'), true) | (KeyCode::Char(' ') | KeyCode::PageDown, false) => p.scroll += page,
            (KeyCode::Char('b'), true) | (KeyCode::PageUp, false) => p.scroll = p.scroll.saturating_sub(page),
            (KeyCode::Char('g'), false) if g => p.scroll = 0,
            (KeyCode::Char('g'), false) => p.pending_g = true,
            (KeyCode::Home, false) => p.scroll = 0,
            (KeyCode::Char('G') | KeyCode::End, false) => p.scroll = usize::MAX,
            (KeyCode::Char('h') | KeyCode::Left, false) => p.hscroll = p.hscroll.saturating_sub(HSCROLL_STEP),
            (KeyCode::Char('l') | KeyCode::Right, false) => p.hscroll += HSCROLL_STEP,
            (KeyCode::Char('0'), false) => p.hscroll = 0,
            _ => {}
        }
        p.clamp(page);
        true
    }

    fn open_prompt(&mut self, kind: PromptKind, input: String) {
        let query = match kind {
            PromptKind::Search => self.search.clone(),
            PromptKind::Filter => self.filter.clone(),
        };
        self.prompt = Some(Prompt { kind, input, before: (query, self.cursor, self.offset) });
    }

    /// A key while the prompt is open. The prompt has been taken out of `self.prompt`; it goes
    /// back unless the key closes it. Every change applies at once.
    fn prompt_key(&mut self, mut p: Prompt, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let slot = p.kind as usize;
        match (key.code, ctrl) {
            (KeyCode::Esc, _) | (KeyCode::Char('c'), true) => {
                let (query, cursor, offset) = p.before;
                match p.kind {
                    PromptKind::Search => {
                        self.search = query;
                        (self.cursor, self.offset) = (cursor, offset);
                        self.count_hits();
                    }
                    PromptKind::Filter => self.set_filter(query),
                }
                return;
            }
            (KeyCode::Enter, _) => {
                if !p.input.is_empty() {
                    self.last_query[slot] = p.input;
                }
                return;
            }
            (KeyCode::Backspace, _) => {
                p.input.pop();
            }
            (KeyCode::Char('u'), true) => p.input.clear(),
            (KeyCode::Char('w'), true) => {
                let kept = p.input.trim_end().rfind(' ').map_or(0, |i| i + 1);
                p.input.truncate(kept);
            }
            (KeyCode::Up, _) => p.input = self.last_query[slot].clone(),
            (KeyCode::Char('f'), true) => self.match_mode.fuzzy = !self.match_mode.fuzzy,
            (KeyCode::Char('t'), true) => self.match_mode.ignore_case = !self.match_mode.ignore_case,
            (KeyCode::Char(c), false) => p.input.push(c),
            _ => {}
        }
        let query = Some(p.input.clone()).filter(|q| !q.is_empty());
        match p.kind {
            PromptKind::Search => {
                self.search = query;
                self.count_hits();
                // Like vim's incsearch: the first match after where the search started.
                let (_, cursor, offset) = p.before;
                (self.cursor, self.offset) = (cursor, offset);
                if let Some(row) = self.find_from((cursor + 1) % self.len().max(1), true) {
                    self.cursor = row;
                }
                self.clamp();
            }
            PromptKind::Filter => self.set_filter(query),
        }
        self.prompt = Some(p);
    }

    fn matches(&self, row: usize, query: &str) -> bool {
        matcher::find(query, &self.history.line(row), self.match_mode).is_some()
    }

    /// The first row matching the search, from `start` (included) forwards or backwards,
    /// wrapping around.
    fn find_from(&self, start: usize, forward: bool) -> Option<usize> {
        let q = self.search.as_deref()?;
        let n = self.len();
        (0..n)
            .map(|i| if forward { (start + i) % n } else { (start + n - i) % n })
            .find(|&r| self.matches(r, q))
    }

    fn next_match(&mut self, forward: bool) {
        if self.search.is_none() {
            self.message = Some("no search: / starts one".into());
            return;
        }
        let n = self.len().max(1);
        let start = if forward { (self.cursor + 1) % n } else { (self.cursor + n - 1) % n };
        match self.find_from(start, forward) {
            Some(row) => self.cursor = row,
            None => self.message = Some("no match".into()),
        }
    }

    fn count_hits(&mut self) {
        self.search_hits = match self.search.as_deref() {
            Some(q) => (0..self.len()).filter(|&r| self.matches(r, q)).count(),
            None => 0,
        };
    }

    fn set_filter(&mut self, filter: Option<String>) {
        self.filter = filter;
        self.swap_rows(App::apply_filter);
    }

    /// Rebuilds the shown rows from all of them: the matching ones, joined up, or all.
    fn apply_filter(&mut self) {
        let all = self.base.take().unwrap_or_else(|| std::mem::take(&mut self.history));
        if self.filter.is_none() && !self.head_only && !self.ref_filter.any() {
            self.history = all;
            return;
        }
        let in_history = if self.head_only { self.head_history(&all) } else { vec![true; all.commits.len()] };
        let mode = self.match_mode;
        let matches = |r: usize| match self.filter.as_deref() {
            Some(q) => matcher::find(q, &all.line(r), mode).is_some(),
            None => true,
        };
        let refs = self.ref_filter;
        let with_refs = |r: usize| {
            !refs.any() || refs.keeps(all.commits[r].is_worktree(), all.decorations.get(&r).map_or(&[], Vec::as_slice))
        };
        self.history = repo::simplify(&all, |r| in_history[r] && with_refs(r) && matches(r));
        self.base = Some(all);
    }

    /// Rows of `history` the layout head reaches (itself included); all of them when the head
    /// is not among them.
    fn head_history(&self, history: &History) -> Vec<bool> {
        let commits = &history.commits;
        let chosen = self.view.head.and_then(|h| commits.iter().position(|c| c.oid == h));
        let Some(head) = chosen.or(history.head) else { return vec![true; commits.len()] };
        let mut keep = vec![false; commits.len()];
        let mut todo = vec![head];
        while let Some(r) = todo.pop() {
            if !std::mem::replace(&mut keep[r], true) {
                todo.extend(&commits[r].parents);
            }
        }
        // The working tree stays when the head is HEAD, on which it sits.
        for (r, c) in commits.iter().enumerate() {
            if c.is_worktree() && c.parents.iter().any(|&p| keep[p]) {
                keep[r] = true;
            }
        }
        keep
    }

    /// Commits in the repository view, filter or not.
    pub fn total(&self) -> usize {
        self.base.as_ref().map_or(self.len(), |b| b.commits.len())
    }

    /// `@`: lays out around the cursor commit, or back around HEAD when it already is the head.
    /// The order starts with the head, so this reloads.
    fn set_head(&mut self) {
        let Some(c) = self.history.commits.get(self.cursor) else { return };
        if self.view.head == Some(c.oid) {
            self.view.head = None;
            self.message = Some("laid out around HEAD".into());
        } else {
            self.view.head = Some(c.oid);
            self.message = Some(format!("laid out around {}", c.short_id()));
        }
        self.reload = true;
        self.head_to_top = true;
    }

    /// The visual range from `anchor` to the cursor, in that order.
    fn visual_rows(&self, anchor: usize) -> Vec<usize> {
        if anchor <= self.cursor {
            (anchor..=self.cursor).collect()
        } else {
            (self.cursor..=anchor).rev().collect()
        }
    }

    /// The rows an action applies to, in the order they were selected: the visual range from
    /// where it started, else the marks, else the cursor row.
    fn selection(&self) -> Vec<usize> {
        match self.visual {
            Some(a) => self.visual_rows(a),
            None if !self.marks.is_empty() => self.marks.clone(),
            None => vec![self.cursor],
        }
    }

    /// `dd` and Enter: diffs the two selected commits, or the one selected and the cursor's
    /// (selected first); with none selected, or only the cursor's, shows the cursor's commit.
    /// Enter (`with_cursor`) counts the cursor's commit as selected, after the others.
    fn diff_selected(&mut self, with_cursor: bool) {
        let Some(cursor) = self.history.commits.get(self.cursor).map(|c| c.oid) else { return };
        let oids = self.selected_oids(with_cursor);
        self.command = match *oids.as_slice() {
            [] => Some(Command::Show(cursor)),
            [one] if one == cursor => Some(Command::Show(cursor)),
            [one] => Some(Command::Diff(one, cursor)),
            [first, second] => Some(Command::Diff(first, second)),
            _ => {
                let counted = if with_cursor { ", counting the cursor's" } else { "" };
                self.message = Some(format!("a diff takes two commits; {} are selected{counted}", oids.len()));
                None
            }
        };
    }

    /// The selected rows (marks and the visual range) as runs of adjacent rows, the run
    /// selected first first. With `with_cursor`, one run and the cursor outside it make two:
    /// the second as many rows from the cursor down (fewer at the end), unless they would run
    /// into the first.
    fn selected_runs(&self, with_cursor: bool) -> Vec<Vec<usize>> {
        let mut selected = self.marks.clone();
        if let Some(anchor) = self.visual {
            selected.extend(self.visual_rows(anchor).into_iter().filter(|r| !self.marks.contains(r)));
        }
        let mut rows: Vec<usize> = selected.iter().copied().filter(|&r| r < self.len()).collect();
        rows.sort_unstable();
        rows.dedup();
        let mut runs: Vec<Vec<usize>> = Vec::new();
        for r in rows {
            match runs.last_mut() {
                Some(run) if run.last() == Some(&(r - 1)) => run.push(r),
                _ => runs.push(vec![r]),
            }
        }
        let when = |run: &Vec<usize>| run.iter().filter_map(|r| selected.iter().position(|s| s == r)).min();
        runs.sort_by_key(when);
        if with_cursor && runs.len() == 1 && !runs[0].contains(&self.cursor) && self.cursor < self.len() {
            let below: Vec<usize> = (self.cursor..(self.cursor + runs[0].len()).min(self.len())).collect();
            if !below.contains(&runs[0][0]) {
                runs.push(below);
            }
        }
        runs
    }

    /// `dr`: the two runs `selected_runs` finds, the cursor's counted in, compared as ranges.
    fn range_diff_selected(&mut self) {
        let runs = self.selected_runs(true);
        match runs.len() {
            2 => self.range_diff_of(&runs),
            1 if !runs[0].contains(&self.cursor) => {
                self.message = Some(format!("{} rows from the cursor down would run into the selected ones", runs[0].len()))
            }
            0 | 1 => self.message = Some("dr compares two ranges: select one (v or Space) and another, or put the cursor on a commit".into()),
            n => self.message = Some(format!("dr compares two ranges; {n} runs of rows are selected")),
        }
    }

    /// `Command::RangeDiff` for two runs of rows, each from its top row to its bottom row.
    fn range_diff_of(&mut self, runs: &[Vec<usize>]) {
        let ends = |run: &Vec<usize>| (self.history.commits[run[0]].oid, self.history.commits[run[run.len() - 1]].oid);
        self.command = Some(Command::RangeDiff(ends(&runs[0]), ends(&runs[1])));
    }

    /// The commits selected, in the order they were selected: the visual range, else the
    /// marks, with the cursor's added at the end if `with_cursor`.
    fn selected_oids(&self, with_cursor: bool) -> Vec<git2::Oid> {
        let mut rows = match self.visual {
            Some(anchor) => self.visual_rows(anchor),
            None => self.marks.clone(),
        };
        if with_cursor && !rows.contains(&self.cursor) {
            rows.push(self.cursor);
        }
        rows.iter().filter_map(|&r| self.history.commits.get(r)).map(|c| c.oid).collect()
    }

    /// `x`: adds the refs on the selected commits to the hidden ones (a detached HEAD stays),
    /// and switches hiding back on if it was off.
    fn hide_selected_refs(&mut self) {
        let mut refs: Vec<String> = Vec::new();
        for d in self.selection().iter().filter_map(|r| self.history.decorations.get(r)).flatten() {
            if let Some(full) = &d.full
                && !refs.contains(full)
                && !(self.view.hiding && self.view.hide.contains(full))
            {
                refs.push(full.clone());
            }
        }
        if refs.is_empty() {
            self.message = Some("no refs to hide here".into());
            return;
        }
        let names: Vec<&str> = refs.iter().map(|r| crate::repo::short_ref(r)).collect();
        self.message = Some(format!("hid {}", names.join(", ")));
        for r in refs {
            if !self.view.hide.contains(&r) {
                self.view.hide.push(r);
            }
        }
        self.view.hiding = true;
        self.visual = None;
        self.reload = true;
    }

    /// Ctrl-d/Ctrl-u: move the view and the cursor together.
    fn scroll_both(&mut self, by: usize, down: bool) {
        let by = by.max(1);
        if down {
            self.offset = (self.offset + by).min(self.max_offset());
            self.cursor += by;
        } else {
            self.offset = self.offset.saturating_sub(by);
            self.cursor = self.cursor.saturating_sub(by);
        }
    }

    /// The top row that has the last row at the bottom of the screen.
    fn max_offset(&self) -> usize {
        self.top_for(self.last(), self.height.saturating_sub(1))
    }

    /// Keeps the cursor on a row and the view on the cursor.
    pub fn clamp(&mut self) {
        self.cursor = self.cursor.min(self.last());
        self.offset = self.offset.min(self.max_offset());
        if self.cursor < self.offset {
            self.offset = self.cursor;
        } else if self.cursor >= self.offset + self.shown_from(self.offset) {
            self.offset = self.top_for(self.cursor, self.height.saturating_sub(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::{Commit, History, View};
    use ratatui::crossterm::event::KeyEvent;

    fn history(ids: &[u8]) -> History {
        let commits = ids
            .iter()
            .enumerate()
            .map(|(i, &id)| Commit {
                // Never all zeros, which is the working tree's id.
                oid: git2::Oid::from_bytes(&[[id; 19].as_slice(), &[0xee]].concat()).unwrap(),
                parents: if i + 1 < ids.len() { vec![i + 1] } else { vec![] },
                author: String::new(),
                date: String::new(),
                summary: String::new(),
                time: 0,
                merge: false,
                merged: 0,
                deleted: false,
            })
            .collect();
        History { commits, head: Some(0), ..History::default() }
    }

    fn app(rows: usize, height: usize) -> App {
        let ids: Vec<u8> = (0..rows as u8).collect();
        let mut app = App::new(history(&ids), View::default());
        app.height = height;
        app
    }

    fn keys(app: &mut App, s: &str) {
        for c in s.chars() {
            app.handle_key(KeyEvent::from(KeyCode::Char(c)));
        }
    }

    fn ctrl(app: &mut App, c: char) {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    }

    #[test]
    fn counts_and_jumps() {
        let mut a = app(100, 10);
        keys(&mut a, "5j");
        assert_eq!(a.cursor, 5);
        keys(&mut a, "G");
        assert_eq!((a.cursor, a.offset), (99, 90));
        keys(&mut a, "gg");
        assert_eq!((a.cursor, a.offset), (0, 0));
        keys(&mut a, "42G");
        assert_eq!(a.cursor, 41);
        keys(&mut a, "7gg");
        assert_eq!(a.cursor, 6);
        keys(&mut a, "k");
        assert_eq!(a.cursor, 5);
        keys(&mut a, "1000j");
        assert_eq!(a.cursor, 99);
    }

    #[test]
    fn screen_relative() {
        let mut a = app(100, 10);
        ctrl(&mut a, 'd');
        assert_eq!((a.cursor, a.offset), (5, 5));
        keys(&mut a, "L");
        assert_eq!(a.cursor, 14);
        keys(&mut a, "M");
        assert_eq!(a.cursor, 9);
        keys(&mut a, "H");
        assert_eq!(a.cursor, 5);
        ctrl(&mut a, 'e');
        assert_eq!((a.cursor, a.offset), (6, 6));
        keys(&mut a, "zz");
        assert_eq!(a.offset, 1);
        keys(&mut a, "zt");
        assert_eq!(a.offset, 6);
        ctrl(&mut a, 'f');
        assert_eq!((a.cursor, a.offset), (16, 16));
        ctrl(&mut a, 'b');
        assert_eq!((a.cursor, a.offset), (15, 6));
    }

    #[test]
    fn starts_on_the_worktree_above_the_head() {
        let make = |worktree: bool| {
            let mut h = history(&[1, 2, 3]);
            h.head = Some(1);
            if worktree {
                h.commits[0].oid = repo::worktree_id();
                h.commits[0].time = 10;
            }
            h
        };
        let a = App::new(make(false), View::default());
        assert_eq!(a.cursor, 1, "no working tree: on HEAD");
        let a = App::new(make(true), View::default());
        assert_eq!((a.cursor, a.offset, a.head_row), (0, 0, Some(1)), "on the working tree; HEAD stays the head");
        // Laid out around another commit: on that one.
        let third = make(true).commits[2].oid;
        let a = App::new(make(true), View { head: Some(third), ..View::default() });
        assert_eq!(a.cursor, 2);
    }

    #[test]
    fn merges_on_screen_are_asked_once() {
        let mut h = history(&(0..30).collect::<Vec<u8>>());
        for r in [2, 5, 25] {
            h.commits[r].merge = true;
        }
        let mut a = App::new(h, View::default());
        a.height = 10;
        let oid = |a: &App, r: usize| a.history.commits[r].oid;
        assert_eq!(a.merges_to_classify(), [oid(&a, 2), oid(&a, 5)], "only those on screen");
        assert!(a.merges_to_classify().is_empty(), "asked already");
        assert!(a.classifying());
        a.merge_classified(oid(&a, 2), MergeKind::Forced);
        a.merge_classified(oid(&a, 5), MergeKind::Resolved);
        assert!(!a.classifying());
        keys(&mut a, "G");
        assert_eq!(a.merges_to_classify(), [oid(&a, 25)]);
        keys(&mut a, "gg");
        assert!(a.merges_to_classify().is_empty(), "remembered");

        keys(&mut a, "6Gm");
        assert_eq!(a.command.take(), Some(Command::Resolution(oid(&a, 5))));
        keys(&mut a, "5Gm");
        assert_eq!((a.command.take(), a.message.as_deref()), (None, Some("m: not a merge")));
    }

    #[test]
    fn marks_and_visual() {
        let mut a = app(20, 10);
        keys(&mut a, " ");
        assert_eq!(a.cursor, 1);
        keys(&mut a, "2 ");
        assert_eq!(a.marks, vec![0, 1, 2]);
        keys(&mut a, "kk ");
        assert_eq!(a.marks, vec![0, 2]);
        keys(&mut a, "10Gv3k");
        assert!(a.is_selected(7) && a.is_selected(9) && !a.is_selected(10));
        keys(&mut a, "v");
        assert_eq!(a.visual, None);
        assert_eq!(a.marks.len(), 6);
        keys(&mut a, "U");
        assert!(a.marks.is_empty());
    }

    #[test]
    fn replace_follows_commits() {
        let mut a = app(20, 10);
        keys(&mut a, "3G 3j ");
        let before = (a.cursor, a.offset, a.marks.clone());
        assert_eq!(before.2, vec![2, 6]);

        // A new commit on top pushes everything down one row.
        let mut ids = vec![100u8];
        ids.extend(0..20u8);
        a.replace(history(&ids));
        assert_eq!(a.cursor, before.0 + 1);
        assert_eq!(a.offset, before.1, "the view stays at the top");
        assert_eq!(a.marks, vec![3, 7]);

        // The marked commit 2 is gone; the other mark moves up with the rows.
        let ids: Vec<u8> = (0..20u8).filter(|&i| i != 2).collect();
        a.replace(history(&ids));
        assert_eq!(a.marks, vec![5]);
        assert_eq!(a.cursor, 6);

        // Scrolled down, the cursor keeps its screen row instead.
        keys(&mut a, "15G");
        let (cursor, offset) = (a.cursor, a.offset);
        assert!(offset > 0);
        let mut ids = vec![100u8, 101];
        ids.extend((0..20u8).filter(|&i| i != 2));
        a.replace(history(&ids));
        assert_eq!((a.cursor, a.offset), (cursor + 2, offset + 2));
    }

    #[test]
    fn help_takes_keys_until_closed() {
        let mut a = app(20, 10);
        keys(&mut a, "?jjk");
        assert_eq!((a.help, a.cursor), (Some(1), 0));
        keys(&mut a, "q");
        assert_eq!((a.help, a.quit), (None, false));
        keys(&mut a, "j?");
        a.handle_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!((a.help, a.cursor), (None, 1));
    }

    #[test]
    fn y_copies_hash_message_branch_and_tag() {
        use crate::repo::{Decoration, RefKind};
        let mut a = app(7, 10);
        // 0 feat ─╮  1 origin/other ─╮  both on 3; 2 is between 0 and 3.
        for (row, parents) in [(0, vec![2]), (1, vec![3]), (2, vec![3])] {
            a.history.commits[row].parents = parents;
        }
        let dec = |kind, name: &str, full: &str| Decoration { kind, name: name.into(), full: Some(full.into()) };
        a.history.decorations.insert(0, vec![
            dec(RefKind::Local, "feat", "refs/heads/feat"),
            dec(RefKind::Remote, "origin/feat", "refs/remotes/origin/feat"),
        ]);
        a.history.decorations.insert(1, vec![
            dec(RefKind::Remote, "origin/HEAD", "refs/remotes/origin/HEAD"),
            dec(RefKind::Remote, "origin/other", "refs/remotes/origin/other"),
        ]);
        a.history.decorations.insert(3, vec![dec(RefKind::Tag, "tag: v1", "refs/tags/v1"), dec(RefKind::Tag, "tag: v2", "refs/tags/v2")]);
        a.history.decorations.insert(4, vec![dec(RefKind::Head, "HEAD -> main", "refs/heads/main")]);
        let oid = |a: &App, r: usize| a.history.commits[r].oid;
        let copied = |a: &mut App| {
            assert_eq!(a.command.take(), Some(Command::Copy));
            a.yank.take().unwrap()
        };

        keys(&mut a, "1Gyy");
        assert_eq!(copied(&mut a).0, oid(&a, 0).to_string()[..10]);
        keys(&mut a, "ym");
        assert_eq!(a.command.take(), Some(Command::CopyMessage(oid(&a, 0))));
        keys(&mut a, "yb");
        assert_eq!(copied(&mut a), ("feat".into(), String::new()), "the local and the remote one are the same name");

        keys(&mut a, "5Gyb");
        assert_eq!(copied(&mut a), ("main".into(), String::new()), "the branch HEAD is on");
        keys(&mut a, "6Gyb");
        assert_eq!(copied(&mut a), ("main".into(), format!("at {}, 1 up", a.history.commits[4].short_id())), "the walk stops at a branch");

        keys(&mut a, "4Gyb");
        let pick = a.pick.as_ref().expect("two lines up, two branches");
        let short = |r: usize| a.history.commits[r].short_id();
        assert_eq!(pick.items, [("other".into(), format!("at {}, 1 up", short(1))), ("feat".into(), format!("at {}, 2 up", short(0)))]);
        keys(&mut a, "jj");
        assert_eq!(a.cursor, 3, "the list takes the keys");
        assert_eq!(a.pick.as_ref().unwrap().cursor, 1);
        a.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(copied(&mut a).0, "feat");
        assert!(a.pick.is_none());

        keys(&mut a, "yt");
        assert_eq!(a.pick.as_ref().unwrap().items.iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["v1", "v2"]);
        keys(&mut a, "2");
        assert_eq!(copied(&mut a).0, "v2");
        keys(&mut a, "yt");
        a.handle_key(KeyEvent::from(KeyCode::Esc));
        assert!(a.pick.is_none() && a.command.is_none());
        keys(&mut a, "kyt");
        assert_eq!((a.command, a.message.as_deref()), (None, Some("no tag here")));
    }

    #[test]
    fn fw_fb_ft_keep_commits_with_those_refs() {
        use crate::repo::{Decoration, RefKind};
        let mut a = titled(&["fix wt", "branch", "fix tag", "plain", "remote", "detached"]);
        let dec = |kind, full: Option<&str>| Decoration { kind, name: String::new(), full: full.map(Into::into) };
        a.history.decorations.insert(0, vec![dec(RefKind::Worktree, None)]);
        a.history.decorations.insert(1, vec![dec(RefKind::Head, Some("refs/heads/main"))]);
        a.history.decorations.insert(2, vec![dec(RefKind::Tag, Some("refs/tags/v1"))]);
        a.history.decorations.insert(4, vec![dec(RefKind::Remote, Some("refs/remotes/origin/x"))]);
        a.history.decorations.insert(5, vec![dec(RefKind::Head, None)]);
        let shown = |a: &App| a.history.commits.iter().map(|c| c.summary.clone()).collect::<Vec<_>>();

        keys(&mut a, "fw");
        assert_eq!(shown(&a), ["fix wt"]);
        keys(&mut a, "fb");
        assert_eq!(shown(&a), ["fix wt", "branch", "remote"], "either; a detached HEAD is no branch");
        keys(&mut a, "fwft");
        assert_eq!(shown(&a), ["branch", "fix tag", "remote"]);
        keys(&mut a, "fffix");
        special(&mut a, KeyCode::Enter);
        assert_eq!(shown(&a), ["fix tag"], "and the text filter too");
        keys(&mut a, "F");
        assert_eq!((a.len(), a.filter.as_deref(), a.ref_filter.any()), (6, None, false));
    }

    #[test]
    fn c_goes_to_the_worktrees_at_the_commit() {
        use crate::repo::Worktree;
        let mut a = app(4, 10);
        let wt = |a: &App, row: usize, path: &str, current: bool| Worktree {
            name: path.into(),
            head: a.history.commits[row].oid,
            current,
            main: false,
            path: path.into(),
            branch: Some(format!("refs/heads/b{row}")),
        };
        a.history.worktrees = vec![wt(&a, 0, "/r", true), wt(&a, 2, "/r/x", false), wt(&a, 2, "/r/y", false)];

        keys(&mut a, "cn");
        assert_eq!((a.command.take(), a.worktree.take()), (Some(Command::Worktree(Go::Switch)), Some("/r".into())));
        keys(&mut a, "jcc");
        assert_eq!((a.command, a.message.as_deref()), (None, Some(format!("no worktree at {}", a.history.commits[1].short_id())).as_deref()));
        keys(&mut a, "jcC");
        let pick = a.pick.as_ref().expect("two worktrees");
        assert_eq!(pick.items, [("/r/x".into(), "b2".into()), ("/r/y".into(), "b2".into())]);
        keys(&mut a, "2");
        assert_eq!((a.command.take(), a.worktree.take()), (Some(Command::Worktree(Go::Claude)), Some("/r/y".into())));
    }

    #[test]
    fn x_hides_refs_of_the_selection() {
        use crate::repo::{Decoration, RefKind};
        let mut a = app(10, 10);
        let dec = |name: &str, full: Option<&str>| Decoration {
            kind: RefKind::Local,
            name: name.into(),
            full: full.map(Into::into),
        };
        a.history.decorations.insert(0, vec![dec("HEAD", None)]);
        a.history.decorations.insert(2, vec![dec("HEAD -> main", Some("refs/heads/main"))]);
        a.history.decorations.insert(4, vec![dec("v1", Some("refs/tags/v1"))]);

        keys(&mut a, "x");
        assert!(a.view.hide.is_empty() && !a.reload, "a detached HEAD is not hidden");
        keys(&mut a, "3G j x");
        assert_eq!(a.view.hide, ["refs/heads/main", "refs/tags/v1"]);
        assert_eq!(a.message.as_deref(), Some("hid main, v1"));
        assert!(a.reload);

        a.reload = false;
        keys(&mut a, "sh");
        assert!(!a.view.hiding && a.reload);
        keys(&mut a, "U5Gx");
        assert!(a.view.hiding, "x switches hiding back on");
        assert_eq!(a.view.hide.len(), 2, "no duplicates");
    }

    #[test]
    fn dialog_takes_keys_until_answered() {
        let mut a = app(10, 10);
        keys(&mut a, "p");
        assert_eq!(a.command.take(), Some(Command::Pull));
        a.dialog = Some(Dialog {
            title: "t".into(),
            lines: vec![],
            choices: vec![('a', "abort", Some(Command::AbortRebase)), ('l', "leave", None)],
        });
        keys(&mut a, "jq");
        assert!(a.dialog.is_some() && !a.quit && a.cursor == 0);
        keys(&mut a, "a");
        assert_eq!((a.dialog.is_none(), a.command), (true, Some(Command::AbortRebase)));
    }

    #[test]
    fn at_sets_and_resets_the_layout_head() {
        let mut a = app(5, 10);
        assert_eq!(a.head_row, Some(0));
        keys(&mut a, "3G@");
        assert!(a.reload);
        // The event loop reloads; here the rows stay as they are.
        a.relayout();
        assert_eq!((a.head_row, a.view.head), (Some(2), Some(a.history.commits[2].oid)));
        // Rows above the head keep off the spine's lane.
        assert_eq!(a.graph[0].cells[0].glyph, ' ');
        assert_eq!(a.graph[2].cells[0].glyph, '●');
        keys(&mut a, "@");
        a.relayout();
        assert_eq!((a.head_row, a.view.head), (Some(0), None));
    }

    #[test]
    fn head_starts_at_the_top() {
        let ids: Vec<u8> = (0..30).collect();
        let mut h = history(&ids);
        h.head = Some(7);
        let mut a = App::new(h, View::default());
        a.height = 10;
        a.settle();
        assert_eq!((a.cursor, a.offset), (7, 7));

        keys(&mut a, "12G@");
        a.replace(history(&ids));
        assert_eq!((a.cursor, a.offset), (11, 11), "after @ the new head is the top row");
        keys(&mut a, "k");
        a.replace(history(&ids));
        assert_eq!(a.offset, 10, "only once");
    }

    /// Rows 0..n with the given subjects.
    fn titled(subjects: &[&str]) -> App {
        let ids: Vec<u8> = (0..subjects.len() as u8).collect();
        let mut h = history(&ids);
        for (c, s) in h.commits.iter_mut().zip(subjects) {
            c.summary = s.to_string();
        }
        let mut a = App::new(h, View::default());
        a.height = 10;
        a
    }

    fn special(a: &mut App, code: KeyCode) {
        a.handle_key(KeyEvent::from(code));
    }

    #[test]
    fn search_as_you_type_and_go_back() {
        let subjects = ["one", "Fix parser", "two", "fix lexer", "three"];
        let mut a = titled(&subjects);
        keys(&mut a, "2G/fix");
        assert_eq!(a.cursor, 3, "first match after where the search started");
        assert_eq!(a.search_hits, 2, "case is ignored");
        special(&mut a, KeyCode::Esc);
        assert_eq!((a.cursor, a.search.as_deref()), (1, None), "Esc goes back");

        keys(&mut a, "/fix");
        special(&mut a, KeyCode::Enter);
        assert_eq!(a.cursor, 3);
        keys(&mut a, "n");
        assert_eq!(a.cursor, 1, "wraps around");
        keys(&mut a, "n");
        assert_eq!(a.cursor, 3);
        keys(&mut a, "N");
        assert_eq!(a.cursor, 1);

        // Exact by default; fuzzy and case-sensitive by toggles.
        keys(&mut a, "/fxlx");
        assert_eq!(a.search_hits, 0);
        a.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        assert_eq!(a.search_hits, 1);
        a.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        a.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        keys(&mut a, "Fix");
        assert_eq!(a.search_hits, 2);
        a.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert_eq!(a.search_hits, 1);
        special(&mut a, KeyCode::Enter);

        special(&mut a, KeyCode::Esc);
        assert_eq!(a.search, None, "Esc clears the highlight");
        keys(&mut a, "/");
        special(&mut a, KeyCode::Up);
        assert_eq!(a.prompt.as_ref().unwrap().input, "Fix");
    }

    #[test]
    fn filter_keeps_matching_commits_joined() {
        let subjects = ["fix a", "other", "fix b", "more", "base fix"];
        let mut a = titled(&subjects);
        keys(&mut a, "fffix");
        assert_eq!(a.len(), 3);
        assert_eq!(a.total(), 5);
        let rows: Vec<&str> = a.history.commits.iter().map(|c| c.summary.as_str()).collect();
        assert_eq!(rows, ["fix a", "fix b", "base fix"]);
        assert_eq!(a.history.commits[0].parents, [1], "joined past the hidden commits");
        special(&mut a, KeyCode::Enter);

        // The prompt starts with the current filter; Esc puts it back as it was.
        keys(&mut a, "ff");
        assert_eq!(a.prompt.as_ref().unwrap().input, "fix");
        keys(&mut a, " b");
        assert_eq!(a.len(), 1);
        special(&mut a, KeyCode::Esc);
        assert_eq!((a.len(), a.filter.as_deref()), (3, Some("fix")));

        keys(&mut a, "F");
        assert_eq!((a.len(), a.filter.as_deref()), (5, None));
    }

    #[test]
    fn start_on_the_head() {
        let ids: Vec<u8> = (0..30).collect();
        let timed = |head: usize, times: &[(usize, i64)]| {
            let mut h = history(&ids);
            h.head = Some(head);
            for c in &mut h.commits {
                c.time = 100;
            }
            for &(r, t) in times {
                h.commits[r].time = t;
            }
            let mut a = App::new(h, View::default());
            a.height = 10;
            a.settle();
            (a.cursor, a.offset)
        };
        // Nothing above the head is newer: the head is the top row.
        assert_eq!(timed(7, &[(2, 50)]), (7, 7));
        // Something above it is newer: the head is centred, with those above it in view. The
        // rows above it join the head's line on a connector line, which takes a screen line.
        assert_eq!(timed(7, &[(2, 150), (5, 200)]), (7, 3));
        assert_eq!(timed(3, &[(0, 150)]), (3, 0));
    }

    #[test]
    fn scrolling_counts_connector_lines() {
        // 0 merges 1 and 2, both on 3: a connector line under 0 (│╲) and under 2 (│╱), so the
        // four rows take six lines.
        let mut h = history(&[0, 1, 2, 3]);
        h.commits[0].parents = vec![1, 2];
        h.commits[1].parents = vec![3];
        let mut a = App::new(h, View::default());
        assert_eq!(a.graph.iter().map(|r| r.below.len()).collect::<Vec<_>>(), [1, 0, 1, 0]);
        a.height = 3;
        keys(&mut a, "G");
        a.clamp();
        assert_eq!((a.cursor, a.offset), (3, 2), "2, its connector line and 3 fill the screen");
        ctrl(&mut a, 'b');
        assert_eq!((a.cursor, a.offset), (1, 0), "0 and its connector line, then 1");
        keys(&mut a, "M");
        assert_eq!(a.cursor, 0);
        ctrl(&mut a, 'f');
        assert_eq!((a.cursor, a.offset), (2, 2));
    }

    #[test]
    fn gh_goes_to_the_head_centred() {
        let ids: Vec<u8> = (0..40).collect();
        let mut h = history(&ids);
        h.head = Some(20);
        let mut a = App::new(h, View::default());
        a.height = 10;
        a.settle();
        keys(&mut a, "G");
        a.settle();
        keys(&mut a, "gh");
        a.settle();
        // Centred: the connector line above the head counts.
        assert_eq!((a.cursor, a.offset), (20, 16));
    }

    #[test]
    fn spine_runs_through_newer_commits_above_the_head() {
        // a-b-c-d-e-f, a newest on top, the head at d: one straight line.
        let ids: Vec<u8> = (0..6).collect();
        let mut h = history(&ids);
        h.head = Some(3);
        for (i, c) in h.commits.iter_mut().enumerate() {
            c.time = 100 - i as i64;
        }
        let a = App::new(h, View::default());
        assert!(a.graph.iter().all(|row| row.cells.len() == 1 && row.cells[0].glyph == '●'), "a straight line");
        assert_eq!(a.head_row, Some(3));
        let heavy: Vec<bool> = a.graph.iter().map(|row| row.cells[0].v_heavy).collect();
        assert_eq!(heavy, [false, false, false, true, true, true], "heavy from the head down");
    }

    #[test]
    fn spine_takes_the_newest_line_to_the_head() {
        // Rows: 0 (newest) on 2; 1 on 2 as well; 2 is the head, on 3.
        let ids: Vec<u8> = (0..4).collect();
        let mut h = history(&ids);
        h.commits[0].parents = vec![2];
        h.commits[1].parents = vec![2];
        h.head = Some(2);
        for (c, t) in h.commits.iter_mut().zip([50, 40, 30, 20]) {
            c.time = t;
        }
        assert_eq!(spine(&h.commits, 2), [0, 2, 3]);
        // If nothing above is newer, the spine starts at the head.
        for c in &mut h.commits {
            c.time = 0;
        }
        assert_eq!(spine(&h.commits, 2), [2, 3]);
    }

    #[test]
    fn settings_by_key_and_in_the_dialog() {
        let mut a = app(20, 10);
        keys(&mut a, "o^rwX");
        assert!(!a.reload && !a.watch && a.view.hiding, "no longer keys of their own");

        keys(&mut a, "so");
        assert_eq!((a.view.order, a.reload), (crate::order::Order::Date, true));
        a.reload = false;
        keys(&mut a, "spsr");
        assert!(a.view.first_parent && a.view.refs_only && a.reload);
        a.reload = false;
        keys(&mut a, "sw");
        assert!(a.watch && !a.reload, "watching needs no reload");
        assert_eq!(a.setting(Setting::Watch), "every 5s");
        keys(&mut a, "sh");
        assert_eq!(a.setting(Setting::Hidden), "show (none set)");

        // The dialog: j k move, Enter changes the one under the cursor, a key its own.
        a.reload = false;
        keys(&mut a, "ss");
        assert_eq!(a.settings, Some(0));
        keys(&mut a, "jjj");
        special(&mut a, KeyCode::Enter);
        assert_eq!((a.settings, a.view.first_parent, a.reload), (Some(3), false, true));
        keys(&mut a, "w");
        assert_eq!((a.settings, a.watch), (Some(5), false), "the key moves the cursor there");
        keys(&mut a, "t");
        assert_eq!((a.diff_tool, a.command.take()), (DiffTool::Difft, Some(Command::SaveState)));
        keys(&mut a, "jjjjj");
        assert_eq!(a.settings, Some(6), "stops at the last");
        keys(&mut a, "q");
        assert!(a.settings.is_none() && !a.quit, "q only closes the dialog");
        keys(&mut a, "sss");
        assert!(a.settings.is_none(), "s closes it as well");
    }

    #[test]
    fn a_shows_only_the_head_history() {
        // Rows: 0 on 2 (a newer tip), 1 on 2 (the head), 2 on 4, 3 on 4 (another branch),
        // 4 the root. The head reaches 1, 2 and 4.
        let ids: Vec<u8> = (0..5).collect();
        let mut h = history(&ids);
        h.commits[0].parents = vec![2];
        h.commits[1].parents = vec![2];
        h.commits[2].parents = vec![4];
        h.commits[3].parents = vec![4];
        h.head = Some(1);
        let mut a = App::new(h, View::default());
        a.height = 10;
        keys(&mut a, "fa");
        let ids: Vec<u8> = a.history.commits.iter().map(|c| c.oid.as_bytes()[0]).collect();
        assert_eq!(ids, [1, 2, 4]);
        assert_eq!(a.history.commits[0].parents, [1], "edges stay as they were");
        assert_eq!((a.total(), a.head_row), (5, Some(0)));
        keys(&mut a, "fa");
        assert_eq!(a.len(), 5);
        keys(&mut a, "faF");
        assert_eq!((a.len(), a.head_only), (5, false), "F clears it too");
    }

    #[test]
    fn sd_cycles_deleted_and_dd_diffs_against_selection_order() {
        let mut a = app(20, 10);
        keys(&mut a, "sd");
        assert_eq!((a.view.deleted, a.reload), (repo::Deleted::Reflog, true));
        let oid = |a: &App, r: usize| a.history.commits[r].oid;

        // Nothing selected: the cursor's commit, as Enter shows it.
        keys(&mut a, "4Gdd");
        assert_eq!(a.command.take(), Some(Command::Show(oid(&a, 3))));
        // One marked: it and the cursor's, the marked one first.
        keys(&mut a, "8G 3Gdd");
        assert_eq!(a.command.take(), Some(Command::Diff(oid(&a, 7), oid(&a, 2))));
        // Only the cursor's own commit marked: as Enter.
        keys(&mut a, "U5G kdd");
        assert_eq!(a.command.take(), Some(Command::Show(oid(&a, 4))));
        // Marked 8, then 3: in that order (main.rs picks the direction).
        keys(&mut a, "U8G 3G dd");
        assert_eq!(a.command.take(), Some(Command::Diff(oid(&a, 7), oid(&a, 2))));
        assert_eq!(a.marks, vec![7, 2]);
        // A third mark: no diff.
        keys(&mut a, "5G dd");
        assert_eq!(a.command, None);
        assert!(a.message.is_some());

        // A visual range of two, from where it started.
        keys(&mut a, "U6Gvkdd");
        assert_eq!(a.command.take(), Some(Command::Diff(oid(&a, 5), oid(&a, 4))));

        // Enter counts the cursor's commit as selected.
        special(&mut a, KeyCode::Esc);
        special(&mut a, KeyCode::Enter);
        assert_eq!(a.command.take(), Some(Command::Show(oid(&a, 4))), "nothing selected but the cursor's");
        keys(&mut a, "8G 3G");
        special(&mut a, KeyCode::Enter);
        assert_eq!(a.command.take(), Some(Command::Diff(oid(&a, 7), oid(&a, 2))));
        keys(&mut a, "U8G 3G 5G");
        special(&mut a, KeyCode::Enter);
        assert_eq!(a.command.take(), None, "two marked and the cursor's: three");
        assert!(a.message.as_ref().is_some_and(|m| m.contains("3 are selected")));
        keys(&mut a, "3G");
        special(&mut a, KeyCode::Enter);
        assert_eq!(a.command.take(), Some(Command::Diff(oid(&a, 7), oid(&a, 2))), "the cursor's is marked already");
        keys(&mut a, "U");

        // dr compares two runs of selected rows, or one and the cursor's commit.
        let one = |a: &App, r: usize| (oid(a, r), oid(a, r));
        keys(&mut a, "7Gdr");
        assert_eq!(a.command.take(), None, "the cursor's alone");
        assert!(a.message.take().is_some_and(|m| m.contains("select one")));
        keys(&mut a, "7G 2Gdr");
        assert_eq!(a.command.take(), Some(Command::RangeDiff(one(&a, 6), one(&a, 1))));
        keys(&mut a, "U8Gv10Gv2Gv3Gdr");
        assert_eq!(a.command.take(), Some(Command::RangeDiff((oid(&a, 7), oid(&a, 9)), (oid(&a, 1), oid(&a, 2)))), "first selected first, the active visual range counted");
        keys(&mut a, "vU8Gv10Gv5Gdr");
        assert_eq!(a.command.take(), Some(Command::RangeDiff((oid(&a, 7), oid(&a, 9)), (oid(&a, 4), oid(&a, 6)))), "a run and as many rows from the cursor");
        keys(&mut a, "7Gdr");
        assert!(a.command.take().is_none() && a.message.take().is_some_and(|m| m.contains("3 rows from the cursor down would run into")));
        keys(&mut a, "19Gdr");
        assert_eq!(a.command.take(), Some(Command::RangeDiff((oid(&a, 7), oid(&a, 9)), (oid(&a, 18), oid(&a, 19)))), "fewer at the end");
        keys(&mut a, "2Gdd");
        assert_eq!(a.command.take(), Some(Command::RangeDiff((oid(&a, 7), oid(&a, 9)), (oid(&a, 1), oid(&a, 3)))), "dd too");
        keys(&mut a, "9Gdr");
        assert!(a.command.take().is_none() && a.message.take().is_some_and(|m| m.contains("select one")), "the cursor inside the run");
        keys(&mut a, "2G 4G dr");
        assert!(a.command.take().is_none() && a.message.take().is_some_and(|m| m.contains("3 runs")));
        keys(&mut a, "U");

        // dd: two runs, one longer than a commit, as dr; two single commits stay a diff.
        keys(&mut a, "8Gv10Gv2G 9G");
        assert_eq!(a.marks, [7, 8, 9, 1], "the cursor's on the run");
        keys(&mut a, "dd");
        assert_eq!(a.command.take(), Some(Command::RangeDiff((oid(&a, 7), oid(&a, 9)), one(&a, 1))));
        keys(&mut a, "U8G 2Gdd");
        assert_eq!(a.command.take(), Some(Command::Diff(oid(&a, 7), oid(&a, 1))));
        keys(&mut a, "U");

        // st switches the tool and asks for it to be saved.
        assert_eq!(a.diff_tool, DiffTool::Diffnav);
        keys(&mut a, "st");
        assert_eq!((a.diff_tool, a.command.take()), (DiffTool::Difft, Some(Command::SaveState)));
    }

    #[test]
    fn range_list_shows_a_pair() {
        use crate::ops::{RangeCommit, RangePair};
        let mut a = app(20, 10);
        let id = |n: u8| git2::Oid::from_bytes(&[n; 20]).unwrap();
        let side = |n: u8| Some(RangeCommit { number: n as usize, oid: id(n), subject: "s".into() });
        let pair = |old, mark, new| RangePair { old, new, mark, text: format!("{mark} line\n    what differs") };
        let pairs = vec![pair(side(1), '=', side(2)), pair(side(3), '!', side(4)), pair(side(5), '<', None), pair(None, '>', side(6))];
        a.ranges = Some(RangeList::new("t".into(), pairs));

        special(&mut a, KeyCode::Enter);
        assert_eq!((a.command, a.message.take().as_deref()), (None, Some("the same change in both ranges")));
        keys(&mut a, "j");
        special(&mut a, KeyCode::Enter);
        let pager = a.pager.as_ref().unwrap();
        assert_eq!((pager.title.as_str(), pager.lines.len()), (format!("git range-diff 3: {} ! 4: {}", repo::short(id(3)), repo::short(id(4))).as_str(), 2));
        keys(&mut a, "q");
        assert!(a.pager.is_none() && a.ranges.is_some(), "q in the pager goes back to the list");
        keys(&mut a, "j");
        special(&mut a, KeyCode::Enter);
        assert_eq!(a.command.take(), Some(Command::Show(id(5))), "only in the old range: the commit");
        keys(&mut a, "jj");
        special(&mut a, KeyCode::Enter);
        assert_eq!(a.command.take(), Some(Command::Show(id(6))), "stops at the last");
        keys(&mut a, "q");
        assert!(a.ranges.is_none() && !a.quit, "q closes the list only");
    }

    #[test]
    fn enter_shows_and_the_pager_scrolls() {
        let mut a = app(20, 10);
        keys(&mut a, "3G");
        special(&mut a, KeyCode::Enter);
        assert_eq!(a.command.take(), Some(Command::Show(a.history.commits[2].oid)));

        let text: Vec<ratatui::text::Line<'static>> = (0..50).map(|i| ratatui::text::Line::raw(format!("line {i}"))).collect();
        a.pager = Some(Pager::new("show".into(), text));
        keys(&mut a, "jjj");
        assert_eq!(a.pager.as_ref().unwrap().scroll, 3);
        assert_eq!(a.cursor, 2, "the graph does not move under the pager");
        keys(&mut a, "G");
        assert_eq!(a.pager.as_ref().unwrap().scroll, 40, "last page");
        keys(&mut a, "gg");
        assert_eq!(a.pager.as_ref().unwrap().scroll, 0);
        keys(&mut a, "q");
        assert!(a.pager.is_none() && !a.quit);
    }

    #[test]
    fn delete_checklist() {
        use crate::ops::Deletables;
        let mut a = app(5, 10);
        keys(&mut a, "2G");
        special(&mut a, KeyCode::Delete);
        assert_eq!(a.command.take(), Some(Command::FindDeletables(a.history.commits[1].oid)));
        a.history.commits[1].oid = repo::worktree_id();
        special(&mut a, KeyCode::Delete);
        assert_eq!(a.command, None, "the working tree has nothing to delete");
        a.history.commits[1].oid = a.history.commits[0].oid;

        let found = Deletables {
            entries: vec![
                (Deletion::LocalBranch("feat".into()), None),
                (Deletion::RemoteBranch { remote: "origin".into(), branch: "feat".into() }, None),
                (Deletion::LocalTag("v1".into()), None),
            ],
            notes: vec![],
        };
        a.delete = Some(DeleteDialog::new("0101010".into(), found));
        special(&mut a, KeyCode::Enter);
        assert!(a.delete.is_some() && a.command.is_none(), "nothing ticked yet");
        keys(&mut a, " jj ");
        assert_eq!(a.cursor, 1, "the graph does not move under the dialog");
        special(&mut a, KeyCode::Enter);
        assert!(a.delete.is_none());
        assert_eq!(a.command, Some(Command::Delete));
        assert_eq!(a.deletions, [Deletion::LocalBranch("feat".into()), Deletion::LocalTag("v1".into())]);

        // A branch in a worktree: Enter asks again; with uncommitted changes there, only Y.
        a.command = None;
        let in_worktree = |changed| Deletion::Worktree {
            name: "wt".into(),
            path: "/x/wt".into(),
            branch: Some("feat".into()),
            changed,
            untracked: 0,
        };
        for (changed, key, deletes) in [(0, 'y', true), (2, 'y', false), (2, 'Y', true)] {
            let found = Deletables { entries: vec![(in_worktree(changed), None)], notes: vec![] };
            a.delete = Some(DeleteDialog::new("0101010".into(), found));
            keys(&mut a, " ");
            special(&mut a, KeyCode::Enter);
            assert!(a.delete.as_ref().unwrap().confirm && a.command.is_none(), "asks first");
            keys(&mut a, &key.to_string());
            assert_eq!(a.command.take().is_some(), deletes, "{changed} changed, {key}");
            if !deletes {
                assert!(a.message.as_ref().unwrap().contains("Y (shift)"));
                keys(&mut a, "n");
                let d = a.delete.as_ref().unwrap();
                assert!(!d.confirm && d.entries[0].2, "back to the list, still ticked");
            }
        }
        // Ticking a branch ticks the worktree it is checked out in; unticking that unticks it.
        let found = Deletables {
            entries: vec![(Deletion::LocalBranch("feat".into()), None), (in_worktree(0), None), (Deletion::LocalTag("v1".into()), None)],
            notes: vec![],
        };
        a.delete = Some(DeleteDialog::new("0101010".into(), found));
        let ticks = |a: &App| a.delete.as_ref().unwrap().entries.iter().map(|e| e.2).collect::<Vec<_>>();
        keys(&mut a, " ");
        assert_eq!(ticks(&a), [true, true, false]);
        keys(&mut a, "j ");
        assert_eq!(ticks(&a), [false, false, false]);
        keys(&mut a, " ");
        assert_eq!(ticks(&a), [false, true, false], "the worktree alone");
        special(&mut a, KeyCode::Enter);
        keys(&mut a, "y");
        assert_eq!(a.command.take(), Some(Command::Delete));
        assert_eq!(a.deletions, [in_worktree(0)]);
        // Both: the worktree goes first.
        a.delete = Some(DeleteDialog::new("0101010".into(), Deletables { entries: vec![(Deletion::LocalBranch("feat".into()), None), (in_worktree(0), None)], notes: vec![] }));
        keys(&mut a, " ");
        special(&mut a, KeyCode::Enter);
        keys(&mut a, "y");
        assert_eq!(a.deletions, [in_worktree(0), Deletion::LocalBranch("feat".into())]);
        a.command = None;

        a.delete = Some(DeleteDialog::new("0101010".into(), Deletables { entries: vec![(Deletion::LocalTag("v1".into()), None)], notes: vec![] }));
        keys(&mut a, "a");
        assert!(a.delete.as_ref().unwrap().entries[0].2, "a ticks all");
        keys(&mut a, "q");
        assert!(a.delete.is_none() && !a.quit, "q only closes the dialog");
    }
}
