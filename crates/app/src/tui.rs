use crate::themes::{Palette, RESET, fg, fg_bold, grad_text};
use crossterm::{
    cursor,
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
        MouseButton, MouseEventKind,
    },
    execute,
    terminal::{self, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::io::{self, Write};
use std::sync::OnceLock;

static UPDATE_TAG: OnceLock<String> = OnceLock::new();

pub fn set_available_update(tag: String) {
    let _ = UPDATE_TAG.set(tag);
}

const BANNER: &[&str] = &[
    "██████╗  █████╗ ██████╗  ██████╗ ███████╗██╗   ██╗██████╗  ██████╗ ██████╗  █████╗ ██████╗ ███████╗██████╗",
    "██╔══██╗██╔══██╗██╔══██╗██╔════╝ ██╔════╝██║   ██║██╔══██╗██╔════╝ ██╔══██╗██╔══██╗██╔══██╗██╔════╝██╔══██╗",
    "██████╔╝███████║██║  ██║██║  ███╗█████╗  ██║   ██║██████╔╝██║  ███╗██████╔╝███████║██║  ██║█████╗  ██████╔╝",
    "██╔══██╗██╔══██║██║  ██║██║   ██║██╔══╝  ██║   ██║██╔═══╝ ██║   ██║██╔══██╗██╔══██║██║  ██║██╔══╝  ██╔══██╗",
    "██████╔╝██║  ██║██████╔╝╚██████╔╝███████╗╚██████╔╝██║     ╚██████╔╝██║  ██║██║  ██║██████╔╝███████╗██║  ██║",
    "╚═════╝ ╚═╝  ╚═╝╚═════╝  ╚═════╝ ╚══════╝ ╚═════╝ ╚═╝      ╚═════╝ ╚═╝  ╚═╝╚═╝  ╚═╝╚═════╝ ╚══════╝╚═╝  ╚═╝",
];
const BANNER_W: usize = 107;

#[cfg(windows)]
fn set_console_icon() {
    use std::ffi::c_void;
    unsafe extern "system" {
        fn GetConsoleWindow() -> *mut c_void;
        fn GetModuleFileNameW(hmodule: *mut c_void, lpfilename: *mut u16, nsize: u32) -> u32;
        fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ExtractIconW(hinst: *mut c_void, lpszexefilename: *const u16, niconindex: u32) -> *mut c_void;
    }
    const WM_SETICON: u32 = 0x0080;
    const ICON_SMALL: usize = 0;
    const ICON_BIG: usize = 1;
    unsafe {
        let hwnd = GetConsoleWindow();
        if hwnd.is_null() {
            return;
        }
        let mut buf = [0u16; 1024];
        let len = GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32);
        if len == 0 {
            return;
        }
        let hicon = ExtractIconW(std::ptr::null_mut(), buf.as_ptr(), 0);
        if !hicon.is_null() && (hicon as usize) > 1 {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL, hicon as isize);
            SendMessageW(hwnd, WM_SETICON, ICON_BIG, hicon as isize);
        }
    }
}

pub fn enter_ui() {
    #[cfg(windows)]
    set_console_icon();
    let mut out = io::stdout();
    let _ = execute!(out, EnterAlternateScreen, cursor::Hide);
    print!("\x1b]0;BadgeForge\x07");
    let _ = out.flush();
}

pub fn leave_ui() {
    let mut out = io::stdout();
    let _ = terminal::disable_raw_mode();
    let _ = execute!(out, cursor::Show, LeaveAlternateScreen);
    let _ = out.flush();
}

fn term_size() -> (usize, usize) {
    terminal::size()
        .map(|(c, r)| (c as usize, r as usize))
        .unwrap_or((100, 30))
}

fn center_pad(cols: usize, width: usize) -> String {
    " ".repeat(cols.saturating_sub(width) / 2)
}

fn char_width(ch: char) -> usize {
    let c = ch as u32;
    if c < 0x20 || (0x7F..=0x9F).contains(&c) {
        return 0;
    }
    if matches!(
        c,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
    ) {
        return 0;
    }
    if matches!(
        c,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3040..=0x3247
            | 0x3250..=0x4DBF
            | 0x4E00..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6B
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F000..=0x1FAFF
            | 0x20000..=0x3FFFD
    ) {
        return 2;
    }
    1
}

fn str_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

fn visible_len(s: &str) -> usize {
    let mut len = 0usize;
    let mut in_esc = false;
    for ch in s.chars() {
        if in_esc {
            if ch.is_ascii_alphabetic() {
                in_esc = false;
            }
        } else if ch == '\x1b' {
            in_esc = true;
        } else {
            len += char_width(ch);
        }
    }
    len
}

fn responsive_box_width(cols: usize, min_w: usize, pct: usize) -> usize {
    let max_fit = cols.saturating_sub(4).max(20);
    let scaled = (cols * pct / 100).max(min_w);
    scaled.min(max_fit)
}

fn wrap_ansi(s: &str, max_width: usize) -> Vec<String> {
    let max_w = max_width.max(4);
    let mut result = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    let mut active_sgr = String::new();
    let mut esc_buf = String::new();
    let mut in_esc = false;
    let mut last_space: Option<(usize, String, usize)> = None; // (byte_idx_in_cur, sgr_at_space, w_after_space_reset)

    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if in_esc {
            esc_buf.push(ch);
            cur.push(ch);
            if ch.is_ascii_alphabetic() {
                in_esc = false;
                if esc_buf == RESET {
                    active_sgr.clear();
                } else if ch == 'm' {
                    active_sgr.push_str(&esc_buf);
                }
                esc_buf.clear();
            }
            i += 1;
            continue;
        }
        if ch == '\x1b' {
            in_esc = true;
            esc_buf.clear();
            esc_buf.push(ch);
            cur.push(ch);
            i += 1;
            continue;
        }
        if ch == '\n' {
            let mut line = std::mem::take(&mut cur);
            if !active_sgr.is_empty() {
                line.push_str(RESET);
            }
            result.push(line);
            cur = active_sgr.clone();
            cur_w = 0;
            last_space = None;
            i += 1;
            continue;
        }

        let cw = char_width(ch);
        if cur_w + cw > max_w && cur_w > 0 {
            if let Some((sp_idx, sp_sgr, _)) = last_space.take() {
                let tail = cur[sp_idx..].trim_start_matches(' ').to_string();
                cur.truncate(sp_idx);
                cur.push_str(RESET);
                result.push(std::mem::take(&mut cur));
                cur = format!("{sp_sgr}{tail}");
                cur_w = visible_len(&cur);
                last_space = None;
                continue;
            } else {
                let mut line = std::mem::take(&mut cur);
                line.push_str(RESET);
                result.push(line);
                cur = active_sgr.clone();
                cur_w = 0;
                last_space = None;
            }
        }

        if ch == ' ' {
            last_space = Some((cur.len(), active_sgr.clone(), cur_w));
        }
        cur.push(ch);
        cur_w += cw;
        i += 1;
    }

    if !cur.is_empty() || result.is_empty() {
        if !active_sgr.is_empty() && !cur.ends_with(RESET) {
            cur.push_str(RESET);
        }
        result.push(cur);
    }
    result
}

#[allow(dead_code)]
pub fn clear_screen() {
    let mut out = io::stdout();
    let _ = execute!(out, terminal::Clear(ClearType::All), cursor::MoveTo(0, 0));
    let _ = out.flush();
}

fn draw_banner_at(p: Palette, subtitle: &str, cols: usize, top_pad: usize) {
    let mut out = io::stdout();
    let _ = execute!(out, terminal::Clear(ClearType::All), cursor::MoveTo(0, 0));
    for _ in 0..top_pad {
        println!();
    }
    if cols >= BANNER_W + 2 {
        let pad = center_pad(cols, BANNER_W);
        for line in BANNER {
            println!("{pad}{}", grad_text(&p.stops, line));
        }
    } else {
        let title = "B A D G E U P G R A D E R";
        let pad = center_pad(cols, title.len());
        println!("{pad}{}", grad_text(&p.stops, title));
    }
    println!();
    let ver = env!("CARGO_PKG_VERSION");
    let upd_plain = UPDATE_TAG
        .get()
        .map(|t| format!(" ↑ {t}"))
        .unwrap_or_default();
    let sub_plain = format!("v{ver}{upd_plain}  ·  {subtitle}");
    let sub_pad = center_pad(cols, str_width(&sub_plain));
    let upd_colored = UPDATE_TAG
        .get()
        .map(|t| format!(" {}↑ {t}{}", fg_bold(p.ok), RESET))
        .unwrap_or_default();
    println!(
        "{sub_pad}{}v{ver}{}{upd_colored}  {}·{}  {}{}{}",
        fg_bold(p.primary),
        RESET,
        fg(p.muted),
        RESET,
        fg(p.text),
        subtitle,
        RESET
    );
    println!();
    let _ = out.flush();
}

pub fn draw_header(p: Palette, subtitle: &str) {
    let (cols, _) = term_size();
    draw_banner_at(p, subtitle, cols, 1);
}

pub fn panel(p: Palette, title: &str, lines: &[String]) {
    let (cols, _) = term_size();
    let min_w = (str_width(title) + 4).max(48);
    let inner_w = responsive_box_width(cols, min_w, 72);
    let content_w = inner_w.saturating_sub(2);

    let pad = center_pad(cols, inner_w + 2);
    let bc = fg(p.border);
    let tc = fg_bold(p.primary);
    let shown_title = truncate_str(title, inner_w.saturating_sub(4));
    let top_fill = inner_w.saturating_sub(str_width(&shown_title) + 3);
    println!("{pad}{bc}╭─ {tc}{shown_title}{bc} {}╮{RESET}", "─".repeat(top_fill));
    for line in lines {
        for wrapped in wrap_ansi(line, content_w) {
            let rpad = inner_w.saturating_sub(visible_len(&wrapped) + 2);
            println!("{pad}{bc}│{RESET} {wrapped}{} {bc}│{RESET}", " ".repeat(rpad));
        }
    }
    println!("{pad}{bc}╰{}╯{RESET}", "─".repeat(inner_w));
}

pub struct LogBox {
    p: Palette,
    title: String,
    subtitle: String,
    max_lines: usize,
    lines: Vec<String>,
}

impl LogBox {
    pub fn new(p: Palette, title: &str, subtitle: &str, max_lines: usize) -> Self {
        let b = Self {
            p,
            title: title.to_string(),
            subtitle: subtitle.to_string(),
            max_lines: max_lines.max(3),
            lines: Vec::new(),
        };
        b.render();
        b
    }

    pub fn push_info(&mut self, tag: &str, msg: &str) {
        self.push_raw(format!("{}•{} {}{tag}:{} {}{msg}{RESET}", fg_bold(self.p.primary), RESET, fg(self.p.muted), RESET, fg(self.p.text)));
    }

    pub fn push_ok(&mut self, tag: &str, msg: &str) {
        self.push_raw(format!("{}✓{} {}{tag}:{} {}{msg}{RESET}", fg_bold(self.p.ok), RESET, fg_bold(self.p.ok), RESET, fg(self.p.text)));
    }

    pub fn push_err(&mut self, tag: &str, msg: &str) {
        self.push_raw(format!("{}✗{} {}{tag}:{} {}{msg}{RESET}", fg_bold(self.p.err), RESET, fg_bold(self.p.err), RESET, fg(self.p.text)));
    }

    fn push_raw(&mut self, line: String) {
        self.lines.push(line);
        let cap = self.max_lines.max(48);
        if self.lines.len() > cap {
            let drain = self.lines.len() - cap;
            self.lines.drain(..drain);
        }
        self.render();
    }

    pub fn render(&self) {
        let (cols, rows) = term_size();
        let banner_lines = if cols >= BANNER_W + 2 { 6 } else { 1 };
        let vis_rows = rows.saturating_sub(banner_lines + 10).clamp(5, 22);
        let box_h = vis_rows + 2;
        let top_pad = rows.saturating_sub(banner_lines + 3 + box_h + 2) / 2;
        draw_banner_at(self.p, &self.subtitle, cols, top_pad);

        let inner_w = responsive_box_width(cols, (str_width(&self.title) + 4).max(44), 78);
        let content_w = inner_w.saturating_sub(2);
        let pad = center_pad(cols, inner_w + 2);
        let bc = fg(self.p.border);
        let tc = fg_bold(self.p.primary);
        let shown_title = truncate_str(&self.title, inner_w.saturating_sub(4));
        let top_fill = inner_w.saturating_sub(str_width(&shown_title) + 3);
        println!("{pad}{bc}╭─ {tc}{shown_title}{bc} {}╮{RESET}", "─".repeat(top_fill));

        let mut wrapped_all: Vec<String> = Vec::new();
        for line in &self.lines {
            wrapped_all.extend(wrap_ansi(line, content_w));
        }
        let start = wrapped_all.len().saturating_sub(vis_rows);
        let visible = &wrapped_all[start..];

        for i in 0..vis_rows {
            if let Some(line) = visible.get(i) {
                let rpad = inner_w.saturating_sub(visible_len(line) + 2);
                println!("{pad}{bc}│{RESET} {line}{} {bc}│{RESET}", " ".repeat(rpad));
            } else {
                println!("{pad}{bc}│{}│{RESET}", " ".repeat(inner_w));
            }
        }
        println!("{pad}{bc}╰{}╯{RESET}", "─".repeat(inner_w));
        let _ = io::stdout().flush();
    }
}

fn truncate_str(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if str_width(s) <= max_width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    let limit = max_width.saturating_sub(1);
    for ch in s.chars() {
        let cw = char_width(ch);
        if w + cw > limit {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

pub fn ok(p: Palette, tag: &str, msg: &str) {
    println!("  {}✓{} {}{tag}:{} {}{msg}{RESET}", fg_bold(p.ok), RESET, fg_bold(p.ok), RESET, fg(p.text));
}

pub fn err(p: Palette, tag: &str, msg: &str) {
    println!("  {}✗{} {}{tag}:{} {}{msg}{RESET}", fg_bold(p.err), RESET, fg_bold(p.err), RESET, fg(p.text));
}

pub fn info(p: Palette, tag: &str, msg: &str) {
    println!("  {}•{} {}{tag}:{} {}{msg}{RESET}", fg_bold(p.primary), RESET, fg(p.muted), RESET, fg(p.text));
}

pub fn pause(p: Palette, label: &str) {
    let (cols, _) = term_size();
    let text = format!("Press Enter to {label}...");
    let pad = center_pad(cols, text.len());
    print!("\n{pad}{}{text}{RESET}", fg(p.muted));
    let _ = io::stdout().flush();
    let mut buf = String::new();
    let _ = io::stdin().read_line(&mut buf);
}

pub fn prompt_line(p: Palette, label: &str) -> String {
    let (cols, _) = term_size();
    let pad = center_pad(cols, 56);
    let mut out = io::stdout();
    let _ = execute!(out, cursor::Show);
    print!("{pad}{}{label}:{} ", fg_bold(p.primary), RESET);
    let _ = out.flush();
    let mut buf = String::new();
    let _ = io::stdin().read_line(&mut buf);
    let _ = execute!(out, cursor::Hide);
    buf.trim().to_string()
}

pub fn copy_to_clipboard(text: &str) -> bool {
    use std::process::{Command, Stdio};
    let cmds: &[(&str, &[&str])] = if cfg!(windows) {
        &[("clip", &[])]
    } else if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else {
        &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["-b", "-i"]),
        ]
    };
    for (bin, args) in cmds {
        if let Ok(mut child) = Command::new(bin)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if child.wait().map(|s| s.success()).unwrap_or(false) {
                return true;
            }
        }
    }
    false
}

pub fn masked_input(p: Palette, label: &str) -> String {
    let (cols, _) = term_size();
    let pad = center_pad(cols, 56);
    let mut out = io::stdout();
    let _ = execute!(out, cursor::Show);
    print!("{pad}{}{label}:{} ", fg_bold(p.primary), RESET);
    let _ = out.flush();
    if terminal::enable_raw_mode().is_err() {
        let mut buf = String::new();
        let _ = io::stdin().read_line(&mut buf);
        let _ = execute!(out, cursor::Hide);
        return buf.trim().to_string();
    }
    let mut chars: Vec<char> = Vec::new();
    loop {
        if let Ok(Event::Key(ev)) = event::read() {
            if ev.kind != KeyEventKind::Press {
                continue;
            }
            match ev.code {
                KeyCode::Enter => break,
                KeyCode::Char('c') if ev.modifiers.contains(KeyModifiers::CONTROL) => {
                    chars.clear();
                    break;
                }
                KeyCode::Backspace => {
                    if chars.pop().is_some() {
                        print!("\x08 \x08");
                        let _ = io::stdout().flush();
                    }
                }
                KeyCode::Char(c) if !c.is_control() => {
                    chars.push(c);
                    print!("{}*{RESET}", fg(p.primary));
                    let _ = io::stdout().flush();
                }
                _ => {}
            }
        }
    }
    let _ = terminal::disable_raw_mode();
    let _ = execute!(out, cursor::Hide);
    println!();
    chars.into_iter().collect()
}

pub fn spawn_stop_listener(stop: std::sync::Arc<std::sync::atomic::AtomicBool>) -> std::thread::JoinHandle<()> {
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    std::thread::spawn(move || {
        let _ = terminal::enable_raw_mode();
        while !stop.load(Ordering::Relaxed) {
            if event::poll(Duration::from_millis(120)).unwrap_or(false) {
                if let Ok(Event::Key(ev)) = event::read() {
                    if ev.kind != KeyEventKind::Press {
                        continue;
                    }
                    let is_ctrl_c = ev.code == KeyCode::Char('c') && ev.modifiers.contains(KeyModifiers::CONTROL);
                    if matches!(ev.code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q')) || is_ctrl_c {
                        stop.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
        }
        let _ = terminal::disable_raw_mode();
    })
}

pub fn arrow_menu(p: Palette, title: &str, items: &[&str], subtitle: &str) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let mut sel = 0usize;
    let mut out = io::stdout();

    let res = 'outer: loop {
        let _ = terminal::disable_raw_mode();
        let (cols, rows) = term_size();
        let banner_lines = if cols >= BANNER_W + 2 { 6 } else { 1 };
        let content_h = banner_lines + 3 + items.len() + 3;
        let top_pad = rows.saturating_sub(content_h) / 2;

        draw_banner_at(p, subtitle, cols, top_pad);

        let max_box_w = cols.saturating_sub(4).max(20);
        let width = items
            .iter()
            .map(|s| str_width(s) + 6)
            .chain(std::iter::once(str_width(title) + 4))
            .max()
            .unwrap_or(48)
            .max(responsive_box_width(cols, 48, 54))
            .min(max_box_w);

        let pad = center_pad(cols, width + 2);
        let box_left = cols.saturating_sub(width + 2) / 2;
        let items_start_row = top_pad + banner_lines + 4;
        let bc = fg(p.border);
        let shown_title = truncate_str(title, width.saturating_sub(4));
        let top_fill = width.saturating_sub(str_width(&shown_title) + 3);
        println!("{pad}{bc}╭─ {}{shown_title}{bc} {}╮{RESET}", fg_bold(p.primary), "─".repeat(top_fill));
        for (i, item) in items.iter().enumerate() {
            let shown = truncate_str(item, width.saturating_sub(4));
            let rpad = width.saturating_sub(str_width(&shown) + 4);
            if i == sel {
                println!(
                    "{pad}{bc}│{RESET} {}❯ {shown}{} {bc}│{RESET}",
                    fg_bold(p.primary),
                    " ".repeat(rpad)
                );
            } else {
                println!(
                    "{pad}{bc}│{RESET}   {}{shown}{} {bc}│{RESET}",
                    fg(p.text),
                    " ".repeat(rpad)
                );
            }
        }
        println!("{pad}{bc}╰{}╯{RESET}", "─".repeat(width));
        let hint = truncate_str("↑/↓ or mouse · Enter/Click select · Esc/q back", cols.saturating_sub(2));
        let hint_pad = center_pad(cols, str_width(&hint));
        println!("{hint_pad}{}{hint}{RESET}", fg(p.muted));
        let _ = out.flush();
        let _ = terminal::enable_raw_mode();
        let _ = execute!(out, EnableMouseCapture);

        loop {
            match event::read() {
                Ok(Event::Resize(_, _)) => break,
                Ok(Event::Mouse(me)) => {
                    let row = me.row as usize;
                    let col = me.column as usize;
                    let inside_x = col >= box_left && col < box_left + width + 2;
                    let inside_y = row >= items_start_row && row < items_start_row + items.len();
                    match me.kind {
                        MouseEventKind::Down(MouseButton::Left) if inside_x && inside_y => {
                            sel = row - items_start_row;
                            break 'outer Some(sel);
                        }
                        MouseEventKind::Moved if inside_x && inside_y => {
                            let hovered = row - items_start_row;
                            if hovered != sel {
                                sel = hovered;
                                break;
                            }
                        }
                        MouseEventKind::ScrollUp => {
                            sel = if sel == 0 { items.len() - 1 } else { sel - 1 };
                            break;
                        }
                        MouseEventKind::ScrollDown => {
                            sel = (sel + 1) % items.len();
                            break;
                        }
                        _ => {}
                    }
                }
                Ok(Event::Key(ev)) if ev.kind == KeyEventKind::Press || ev.kind == KeyEventKind::Repeat => {
                    match ev.code {
                        KeyCode::Up | KeyCode::Char('k') => {
                            sel = if sel == 0 { items.len() - 1 } else { sel - 1 };
                            break;
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            sel = (sel + 1) % items.len();
                            break;
                        }
                        KeyCode::Enter => break 'outer Some(sel),
                        KeyCode::Esc | KeyCode::Char('q') => break 'outer None,
                        KeyCode::Char('c') if ev.modifiers.contains(KeyModifiers::CONTROL) => {
                            break 'outer None;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    };

    let _ = execute!(out, DisableMouseCapture);
    let _ = terminal::disable_raw_mode();
    res
}
