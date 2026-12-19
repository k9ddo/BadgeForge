#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeKind {
    Purple,
    Pink,
    Gold,
    HypeSquad,
    Cyan,
}

impl ThemeKind {
    pub const ALL: &'static [ThemeKind] = &[
        ThemeKind::Purple,
        ThemeKind::Pink,
        ThemeKind::Gold,
        ThemeKind::HypeSquad,
        ThemeKind::Cyan,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ThemeKind::Purple => "Purple",
            ThemeKind::Pink => "Pink",
            ThemeKind::Gold => "Gold",
            ThemeKind::HypeSquad => "HypeSquad",
            ThemeKind::Cyan => "Cyan",
        }
    }

    pub fn from_name(name: &str) -> Self {
        Self::ALL
            .iter()
            .copied()
            .find(|t| t.name().eq_ignore_ascii_case(name))
            .unwrap_or(ThemeKind::Purple)
    }

    pub fn palette(self) -> Palette {
        match self {
            ThemeKind::Purple => Palette {
                stops: [(192, 132, 252), (168, 85, 247), (124, 58, 237)],
                primary: (168, 85, 247),
                border: (107, 68, 154),
                text: (234, 232, 244),
                muted: (146, 140, 170),
                ok: (68, 207, 132),
                err: (244, 96, 112),
                warn: (250, 204, 21),
            },
            ThemeKind::Pink => Palette {
                stops: [(255, 118, 178), (244, 143, 198), (192, 132, 252)],
                primary: (244, 134, 178),
                border: (120, 68, 96),
                text: (232, 232, 240),
                muted: (140, 140, 158),
                ok: (68, 207, 132),
                err: (244, 96, 112),
                warn: (250, 204, 21),
            },
            ThemeKind::Gold => Palette {
                stops: [(255, 224, 102), (237, 203, 64), (196, 148, 24)],
                primary: (237, 203, 64),
                border: (122, 104, 42),
                text: (234, 236, 242),
                muted: (146, 150, 166),
                ok: (63, 203, 149),
                err: (240, 98, 108),
                warn: (251, 191, 36),
            },
            ThemeKind::HypeSquad => Palette {
                stops: [(144, 121, 222), (225, 113, 95), (63, 203, 179)],
                primary: (164, 140, 235),
                border: (94, 82, 138),
                text: (232, 232, 240),
                muted: (152, 152, 168),
                ok: (63, 203, 179),
                err: (225, 113, 95),
                warn: (245, 188, 92),
            },
            ThemeKind::Cyan => Palette {
                stops: [(56, 189, 248), (99, 102, 241), (45, 212, 191)],
                primary: (56, 189, 248),
                border: (52, 92, 128),
                text: (234, 242, 250),
                muted: (136, 156, 178),
                ok: (52, 211, 153),
                err: (248, 113, 113),
                warn: (250, 204, 21),
            },
        }
    }
}

pub type Rgb = (u8, u8, u8);

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub stops: [Rgb; 3],
    pub primary: Rgb,
    pub border: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub ok: Rgb,
    pub err: Rgb,
    #[allow(dead_code)]
    pub warn: Rgb,
}

pub fn fg(c: Rgb) -> String {
    format!("\x1b[38;2;{};{};{}m", c.0, c.1, c.2)
}

pub fn fg_bold(c: Rgb) -> String {
    format!("\x1b[1;38;2;{};{};{}m", c.0, c.1, c.2)
}

pub const RESET: &str = "\x1b[0m";

pub fn grad_at(stops: &[Rgb; 3], t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let s = t * 2.0;
    let (a, b, f) = if s < 1.0 {
        (stops[0], stops[1], s)
    } else {
        (stops[1], stops[2], s - 1.0)
    };
    (
        (a.0 as f32 + (b.0 as f32 - a.0 as f32) * f).round() as u8,
        (a.1 as f32 + (b.1 as f32 - a.1 as f32) * f).round() as u8,
        (a.2 as f32 + (b.2 as f32 - a.2 as f32) * f).round() as u8,
    )
}

pub fn grad_text(stops: &[Rgb; 3], text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len().max(1);
    let mut out = String::new();
    for (i, ch) in chars.into_iter().enumerate() {
        if ch == ' ' {
            out.push(' ');
        } else {
            let t = if n > 1 { i as f32 / (n - 1) as f32 } else { 0.0 };
            out.push_str(&fg_bold(grad_at(stops, t)));
            out.push(ch);
        }
    }
    out.push_str(RESET);
    out
}
