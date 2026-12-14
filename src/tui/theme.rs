//! Curated true-color TUI themes with persistent selection.
//!
//! Themes are switched live via `F7` / `Shift+F7` / `Ctrl+T` and saved to
//! `~/.freemux/theme` (or `$FREEMUX_HOME/theme`).

use std::path::{Path, PathBuf};

use ratatui::style::Color;

/// Available TUI color themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeKind {
    #[default]
    TokyoNight,
    CatppuccinMocha,
    GruvboxWarm,
    NordFrost,
    CyberpunkObsidian,
    RosePineMoon,
    DraculaVivid,
    KanagawaWave,
    EverforestDark,
    SolarizedMidnight,
    MatrixPhosphor,
    MonokaiPro,
    OneDark,
    GitHubDark,
    AyuMirage,
    Synthwave84,
    NightOwl,
    AmberCrt,
    Vesper,
    GitHubLight,
    CatppuccinLatte,
    GruvboxLight,
}

impl ThemeKind {
    /// Ordered list of all selectable themes.
    pub const ALL: [ThemeKind; 22] = [
        ThemeKind::TokyoNight,
        ThemeKind::CatppuccinMocha,
        ThemeKind::GruvboxWarm,
        ThemeKind::NordFrost,
        ThemeKind::CyberpunkObsidian,
        ThemeKind::RosePineMoon,
        ThemeKind::DraculaVivid,
        ThemeKind::KanagawaWave,
        ThemeKind::EverforestDark,
        ThemeKind::SolarizedMidnight,
        ThemeKind::MatrixPhosphor,
        ThemeKind::MonokaiPro,
        ThemeKind::OneDark,
        ThemeKind::GitHubDark,
        ThemeKind::AyuMirage,
        ThemeKind::Synthwave84,
        ThemeKind::NightOwl,
        ThemeKind::AmberCrt,
        ThemeKind::Vesper,
        ThemeKind::GitHubLight,
        ThemeKind::CatppuccinLatte,
        ThemeKind::GruvboxLight,
    ];

    /// Short human-readable label displayed in the header and status bar.
    pub fn display_name(self) -> &'static str {
        match self {
            ThemeKind::TokyoNight => "Tokyo Night",
            ThemeKind::CatppuccinMocha => "Catppuccin Mocha",
            ThemeKind::GruvboxWarm => "Gruvbox Warm",
            ThemeKind::NordFrost => "Nord Frost",
            ThemeKind::CyberpunkObsidian => "Cyberpunk Obsidian",
            ThemeKind::RosePineMoon => "Rose Pine Moon",
            ThemeKind::DraculaVivid => "Dracula Vivid",
            ThemeKind::KanagawaWave => "Kanagawa Wave",
            ThemeKind::EverforestDark => "Everforest Dark",
            ThemeKind::SolarizedMidnight => "Solarized Midnight",
            ThemeKind::MatrixPhosphor => "Matrix Phosphor",
            ThemeKind::MonokaiPro => "Monokai Pro",
            ThemeKind::OneDark => "One Dark",
            ThemeKind::GitHubDark => "GitHub Dark",
            ThemeKind::AyuMirage => "Ayu Mirage",
            ThemeKind::Synthwave84 => "Synthwave '84",
            ThemeKind::NightOwl => "Night Owl",
            ThemeKind::AmberCrt => "Amber CRT",
            ThemeKind::Vesper => "Vesper",
            ThemeKind::GitHubLight => "GitHub Light",
            ThemeKind::CatppuccinLatte => "Catppuccin Latte",
            ThemeKind::GruvboxLight => "Gruvbox Light",
        }
    }

    /// Crisp 1-line description shown inside the interactive Theme Picker.
    pub fn tagline(self) -> &'static str {
        match self {
            ThemeKind::TokyoNight => "Midnight indigo + electric blue & violet",
            ThemeKind::CatppuccinMocha => "Soft dark mocha + pastel lavender & sky",
            ThemeKind::GruvboxWarm => "Retro charcoal + amber orange & warm gold",
            ThemeKind::NordFrost => "Arctic slate + glacier cyan & muted sage",
            ThemeKind::CyberpunkObsidian => "Deep obsidian + neon cyan & hot magenta",
            ThemeKind::RosePineMoon => "Twilight plum + rose gold & misty iris",
            ThemeKind::DraculaVivid => "Vampire slate + vivid purple & mint green",
            ThemeKind::KanagawaWave => "Sumi ink + Edo wave blue & sakura blossom",
            ThemeKind::EverforestDark => "Deep pine forest + mossy green & warm sand",
            ThemeKind::SolarizedMidnight => "Abyssal ocean teal + crisp cyan & solar gold",
            ThemeKind::MatrixPhosphor => "Pitch-black terminal + CRT phosphor emerald",
            ThemeKind::MonokaiPro => "Warm graphite + coral pink, sun gold & mint",
            ThemeKind::OneDark => "Atom graphite + calm blue, purple & green",
            ThemeKind::GitHubDark => "Night canvas + link blue & merge purple",
            ThemeKind::AyuMirage => "Blue-grey dusk + warm amber & sky",
            ThemeKind::Synthwave84 => "Sunset violet + neon pink, cyan & yellow",
            ThemeKind::NightOwl => "Deep navy + aqua, violet & lime",
            ThemeKind::AmberCrt => "Black glass + warm amber phosphor",
            ThemeKind::Vesper => "Quiet near-black + peach & mint",
            ThemeKind::GitHubLight => "Clean white page + link blue & purple",
            ThemeKind::CatppuccinLatte => "Soft light cream + mauve & sapphire",
            ThemeKind::GruvboxLight => "Warm parchment + burnt orange & olive",
        }
    }

    /// Stable lowercase identifier persisted in `~/.freemux/theme`.
    pub fn slug(self) -> &'static str {
        match self {
            ThemeKind::TokyoNight => "tokyo-night",
            ThemeKind::CatppuccinMocha => "catppuccin-mocha",
            ThemeKind::GruvboxWarm => "gruvbox-warm",
            ThemeKind::NordFrost => "nord-frost",
            ThemeKind::CyberpunkObsidian => "cyberpunk-obsidian",
            ThemeKind::RosePineMoon => "rose-pine-moon",
            ThemeKind::DraculaVivid => "dracula-vivid",
            ThemeKind::KanagawaWave => "kanagawa-wave",
            ThemeKind::EverforestDark => "everforest-dark",
            ThemeKind::SolarizedMidnight => "solarized-midnight",
            ThemeKind::MatrixPhosphor => "matrix-phosphor",
            ThemeKind::MonokaiPro => "monokai-pro",
            ThemeKind::OneDark => "one-dark",
            ThemeKind::GitHubDark => "github-dark",
            ThemeKind::AyuMirage => "ayu-mirage",
            ThemeKind::Synthwave84 => "synthwave-84",
            ThemeKind::NightOwl => "night-owl",
            ThemeKind::AmberCrt => "amber-crt",
            ThemeKind::Vesper => "vesper",
            ThemeKind::GitHubLight => "github-light",
            ThemeKind::CatppuccinLatte => "catppuccin-latte",
            ThemeKind::GruvboxLight => "gruvbox-light",
        }
    }

    /// Parses a slug or display name (case-insensitive), returning `None` if unknown.
    pub fn from_slug(s: &str) -> Option<Self> {
        let normalized = s.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|t| t.slug() == normalized || t.display_name().to_ascii_lowercase() == normalized)
    }

    /// 1-based position in `ThemeKind::ALL`.
    pub fn index_1_based(self) -> usize {
        Self::ALL.iter().position(|&t| t == self).unwrap_or(0) + 1
    }

    /// Cycles to the next (`forward == true`) or previous (`forward == false`) theme.
    #[cfg(test)]
    pub fn cycle(self, forward: bool) -> Self {
        let len = Self::ALL.len();
        let idx = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        let next = if forward {
            (idx + 1) % len
        } else {
            (idx + len - 1) % len
        };
        Self::ALL[next]
    }

    /// Resolved 24-bit RGB palette for this theme.
    pub const fn palette(self) -> Theme {
        match self {
            ThemeKind::TokyoNight => Theme {
                bg_canvas: Color::Rgb(22, 24, 34),
                bg_surface: Color::Rgb(16, 17, 26),
                bg_elevated: Color::Rgb(30, 33, 48),
                border_dim: Color::Rgb(54, 60, 86),
                border_focus: Color::Rgb(122, 162, 247),
                accent: Color::Rgb(122, 162, 247),
                accent_alt: Color::Rgb(187, 154, 247),
                accent_cyan: Color::Rgb(125, 207, 255),
                text: Color::Rgb(205, 214, 244),
                text_muted: Color::Rgb(138, 147, 184),
                dim: Color::Rgb(96, 105, 146),
                ok: Color::Rgb(115, 218, 202),
                warn: Color::Rgb(224, 175, 104),
                err: Color::Rgb(247, 118, 142),
                select_bg: Color::Rgb(40, 45, 68),
                ink_dark: Color::Rgb(16, 17, 26),
                logo_agent: Color::Rgb(137, 180, 250),
                logo_agent_sh: Color::Rgb(64, 73, 112),
                logo_mux: Color::Rgb(187, 154, 247),
                logo_mux_sh: Color::Rgb(86, 70, 124),
            },
            ThemeKind::CatppuccinMocha => Theme {
                bg_canvas: Color::Rgb(30, 30, 46),
                bg_surface: Color::Rgb(24, 24, 37),
                bg_elevated: Color::Rgb(42, 43, 62),
                border_dim: Color::Rgb(69, 71, 90),
                border_focus: Color::Rgb(203, 166, 247),
                accent: Color::Rgb(203, 166, 247),
                accent_alt: Color::Rgb(245, 194, 231),
                accent_cyan: Color::Rgb(137, 220, 235),
                text: Color::Rgb(205, 214, 244),
                text_muted: Color::Rgb(166, 173, 200),
                dim: Color::Rgb(108, 112, 134),
                ok: Color::Rgb(166, 227, 161),
                warn: Color::Rgb(249, 226, 175),
                err: Color::Rgb(243, 139, 168),
                select_bg: Color::Rgb(49, 50, 68),
                ink_dark: Color::Rgb(17, 17, 27),
                logo_agent: Color::Rgb(203, 166, 247),
                logo_agent_sh: Color::Rgb(98, 79, 126),
                logo_mux: Color::Rgb(137, 220, 235),
                logo_mux_sh: Color::Rgb(67, 108, 120),
            },
            ThemeKind::GruvboxWarm => Theme {
                bg_canvas: Color::Rgb(40, 40, 40),
                bg_surface: Color::Rgb(29, 32, 33),
                bg_elevated: Color::Rgb(50, 48, 47),
                border_dim: Color::Rgb(80, 73, 69),
                border_focus: Color::Rgb(254, 128, 25),
                accent: Color::Rgb(254, 128, 25),
                accent_alt: Color::Rgb(250, 189, 47),
                accent_cyan: Color::Rgb(131, 165, 152),
                text: Color::Rgb(235, 219, 178),
                text_muted: Color::Rgb(189, 174, 147),
                dim: Color::Rgb(146, 131, 116),
                ok: Color::Rgb(184, 187, 38),
                warn: Color::Rgb(250, 189, 47),
                err: Color::Rgb(251, 73, 52),
                select_bg: Color::Rgb(60, 56, 54),
                ink_dark: Color::Rgb(29, 32, 33),
                logo_agent: Color::Rgb(250, 189, 47),
                logo_agent_sh: Color::Rgb(124, 93, 28),
                logo_mux: Color::Rgb(254, 128, 25),
                logo_mux_sh: Color::Rgb(128, 64, 18),
            },
            ThemeKind::NordFrost => Theme {
                bg_canvas: Color::Rgb(46, 52, 64),
                bg_surface: Color::Rgb(36, 41, 51),
                bg_elevated: Color::Rgb(59, 66, 82),
                border_dim: Color::Rgb(76, 86, 106),
                border_focus: Color::Rgb(136, 192, 208),
                accent: Color::Rgb(136, 192, 208),
                accent_alt: Color::Rgb(129, 161, 193),
                accent_cyan: Color::Rgb(143, 188, 187),
                text: Color::Rgb(236, 239, 244),
                text_muted: Color::Rgb(216, 222, 233),
                dim: Color::Rgb(127, 139, 161),
                ok: Color::Rgb(163, 190, 140),
                warn: Color::Rgb(235, 203, 139),
                err: Color::Rgb(191, 97, 106),
                select_bg: Color::Rgb(67, 76, 94),
                ink_dark: Color::Rgb(36, 41, 51),
                logo_agent: Color::Rgb(136, 192, 208),
                logo_agent_sh: Color::Rgb(67, 94, 108),
                logo_mux: Color::Rgb(129, 161, 193),
                logo_mux_sh: Color::Rgb(64, 80, 102),
            },
            ThemeKind::CyberpunkObsidian => Theme {
                bg_canvas: Color::Rgb(15, 17, 26),
                bg_surface: Color::Rgb(10, 11, 18),
                bg_elevated: Color::Rgb(23, 27, 42),
                border_dim: Color::Rgb(48, 54, 82),
                border_focus: Color::Rgb(0, 229, 255),
                accent: Color::Rgb(0, 229, 255),
                accent_alt: Color::Rgb(255, 71, 163),
                accent_cyan: Color::Rgb(128, 244, 255),
                text: Color::Rgb(230, 238, 255),
                text_muted: Color::Rgb(144, 160, 196),
                dim: Color::Rgb(85, 97, 131),
                ok: Color::Rgb(57, 255, 180),
                warn: Color::Rgb(255, 211, 61),
                err: Color::Rgb(255, 85, 114),
                select_bg: Color::Rgb(28, 36, 58),
                ink_dark: Color::Rgb(10, 11, 18),
                logo_agent: Color::Rgb(0, 229, 255),
                logo_agent_sh: Color::Rgb(0, 104, 126),
                logo_mux: Color::Rgb(255, 71, 163),
                logo_mux_sh: Color::Rgb(122, 34, 82),
            },
            ThemeKind::RosePineMoon => Theme {
                bg_canvas: Color::Rgb(35, 33, 54),
                bg_surface: Color::Rgb(25, 23, 36),
                bg_elevated: Color::Rgb(42, 39, 63),
                border_dim: Color::Rgb(68, 65, 90),
                border_focus: Color::Rgb(234, 154, 151),
                accent: Color::Rgb(234, 154, 151),
                accent_alt: Color::Rgb(196, 167, 231),
                accent_cyan: Color::Rgb(156, 207, 216),
                text: Color::Rgb(224, 222, 244),
                text_muted: Color::Rgb(144, 140, 170),
                dim: Color::Rgb(118, 114, 142),
                ok: Color::Rgb(62, 143, 176),
                warn: Color::Rgb(246, 193, 119),
                err: Color::Rgb(235, 111, 146),
                select_bg: Color::Rgb(57, 53, 82),
                ink_dark: Color::Rgb(25, 23, 36),
                logo_agent: Color::Rgb(234, 154, 151),
                logo_agent_sh: Color::Rgb(116, 76, 80),
                logo_mux: Color::Rgb(196, 167, 231),
                logo_mux_sh: Color::Rgb(96, 80, 118),
            },
            ThemeKind::DraculaVivid => Theme {
                bg_canvas: Color::Rgb(40, 42, 54),
                bg_surface: Color::Rgb(29, 31, 41),
                bg_elevated: Color::Rgb(52, 55, 70),
                border_dim: Color::Rgb(68, 71, 90),
                border_focus: Color::Rgb(189, 147, 249),
                accent: Color::Rgb(189, 147, 249),
                accent_alt: Color::Rgb(255, 121, 198),
                accent_cyan: Color::Rgb(139, 233, 253),
                text: Color::Rgb(248, 248, 242),
                text_muted: Color::Rgb(189, 195, 215),
                dim: Color::Rgb(119, 133, 175),
                ok: Color::Rgb(80, 250, 123),
                warn: Color::Rgb(241, 250, 140),
                err: Color::Rgb(255, 85, 85),
                select_bg: Color::Rgb(68, 71, 90),
                ink_dark: Color::Rgb(25, 26, 35),
                logo_agent: Color::Rgb(189, 147, 249),
                logo_agent_sh: Color::Rgb(92, 68, 130),
                logo_mux: Color::Rgb(255, 121, 198),
                logo_mux_sh: Color::Rgb(126, 54, 96),
            },
            ThemeKind::KanagawaWave => Theme {
                bg_canvas: Color::Rgb(31, 31, 40),
                bg_surface: Color::Rgb(22, 22, 29),
                bg_elevated: Color::Rgb(42, 42, 55),
                border_dim: Color::Rgb(54, 54, 70),
                border_focus: Color::Rgb(126, 156, 216),
                accent: Color::Rgb(126, 156, 216),
                accent_alt: Color::Rgb(149, 127, 184),
                accent_cyan: Color::Rgb(127, 180, 202),
                text: Color::Rgb(220, 215, 186),
                text_muted: Color::Rgb(166, 166, 156),
                dim: Color::Rgb(142, 140, 126),
                ok: Color::Rgb(152, 187, 108),
                warn: Color::Rgb(230, 195, 132),
                err: Color::Rgb(228, 104, 118),
                select_bg: Color::Rgb(45, 79, 103),
                ink_dark: Color::Rgb(22, 22, 29),
                logo_agent: Color::Rgb(126, 156, 216),
                logo_agent_sh: Color::Rgb(58, 74, 108),
                logo_mux: Color::Rgb(210, 126, 153),
                logo_mux_sh: Color::Rgb(104, 62, 76),
            },
            ThemeKind::EverforestDark => Theme {
                bg_canvas: Color::Rgb(45, 53, 59),
                bg_surface: Color::Rgb(35, 42, 46),
                bg_elevated: Color::Rgb(55, 65, 69),
                border_dim: Color::Rgb(79, 88, 88),
                border_focus: Color::Rgb(167, 192, 128),
                accent: Color::Rgb(167, 192, 128),
                accent_alt: Color::Rgb(131, 192, 146),
                accent_cyan: Color::Rgb(127, 187, 179),
                text: Color::Rgb(211, 198, 170),
                text_muted: Color::Rgb(157, 169, 160),
                dim: Color::Rgb(135, 142, 128),
                ok: Color::Rgb(167, 192, 128),
                warn: Color::Rgb(219, 188, 127),
                err: Color::Rgb(230, 126, 128),
                select_bg: Color::Rgb(66, 80, 71),
                ink_dark: Color::Rgb(35, 42, 46),
                logo_agent: Color::Rgb(167, 192, 128),
                logo_agent_sh: Color::Rgb(80, 96, 62),
                logo_mux: Color::Rgb(131, 192, 146),
                logo_mux_sh: Color::Rgb(62, 94, 72),
            },
            ThemeKind::SolarizedMidnight => Theme {
                bg_canvas: Color::Rgb(0, 43, 54),
                bg_surface: Color::Rgb(0, 32, 41),
                bg_elevated: Color::Rgb(7, 54, 66),
                border_dim: Color::Rgb(36, 78, 90),
                border_focus: Color::Rgb(38, 139, 210),
                accent: Color::Rgb(38, 139, 210),
                accent_alt: Color::Rgb(108, 113, 196),
                accent_cyan: Color::Rgb(42, 161, 152),
                text: Color::Rgb(238, 232, 213),
                text_muted: Color::Rgb(147, 161, 161),
                dim: Color::Rgb(115, 132, 134),
                ok: Color::Rgb(133, 153, 0),
                warn: Color::Rgb(181, 137, 0),
                err: Color::Rgb(220, 50, 47),
                select_bg: Color::Rgb(12, 74, 90),
                ink_dark: Color::Rgb(0, 32, 41),
                logo_agent: Color::Rgb(42, 161, 152),
                logo_agent_sh: Color::Rgb(18, 78, 76),
                logo_mux: Color::Rgb(38, 139, 210),
                logo_mux_sh: Color::Rgb(18, 68, 104),
            },
            ThemeKind::MatrixPhosphor => Theme {
                bg_canvas: Color::Rgb(8, 14, 10),
                bg_surface: Color::Rgb(4, 8, 5),
                bg_elevated: Color::Rgb(14, 26, 18),
                border_dim: Color::Rgb(24, 66, 36),
                border_focus: Color::Rgb(0, 230, 118),
                accent: Color::Rgb(0, 230, 118),
                accent_alt: Color::Rgb(118, 255, 3),
                accent_cyan: Color::Rgb(105, 240, 174),
                text: Color::Rgb(200, 247, 212),
                text_muted: Color::Rgb(108, 176, 130),
                dim: Color::Rgb(58, 112, 74),
                ok: Color::Rgb(0, 230, 118),
                warn: Color::Rgb(178, 255, 89),
                err: Color::Rgb(255, 92, 92),
                select_bg: Color::Rgb(16, 46, 26),
                ink_dark: Color::Rgb(4, 8, 5),
                logo_agent: Color::Rgb(0, 230, 118),
                logo_agent_sh: Color::Rgb(0, 96, 48),
                logo_mux: Color::Rgb(118, 255, 3),
                logo_mux_sh: Color::Rgb(52, 112, 8),
            },
            ThemeKind::MonokaiPro => Theme {
                bg_canvas: Color::Rgb(45, 42, 46),
                bg_surface: Color::Rgb(34, 31, 34),
                bg_elevated: Color::Rgb(58, 54, 59),
                border_dim: Color::Rgb(91, 89, 92),
                border_focus: Color::Rgb(255, 216, 102),
                accent: Color::Rgb(255, 216, 102),
                accent_alt: Color::Rgb(255, 97, 136),
                accent_cyan: Color::Rgb(120, 220, 232),
                text: Color::Rgb(252, 252, 250),
                text_muted: Color::Rgb(193, 192, 192),
                dim: Color::Rgb(125, 123, 125),
                ok: Color::Rgb(169, 220, 118),
                warn: Color::Rgb(252, 152, 103),
                err: Color::Rgb(255, 97, 136),
                select_bg: Color::Rgb(64, 62, 65),
                ink_dark: Color::Rgb(34, 31, 34),
                logo_agent: Color::Rgb(255, 97, 136),
                logo_agent_sh: Color::Rgb(122, 46, 66),
                logo_mux: Color::Rgb(255, 216, 102),
                logo_mux_sh: Color::Rgb(124, 104, 48),
            },
            ThemeKind::OneDark => Theme {
                bg_canvas: Color::Rgb(40, 44, 52),
                bg_surface: Color::Rgb(33, 37, 43),
                bg_elevated: Color::Rgb(49, 54, 63),
                border_dim: Color::Rgb(62, 68, 81),
                border_focus: Color::Rgb(97, 175, 239),
                accent: Color::Rgb(97, 175, 239),
                accent_alt: Color::Rgb(198, 120, 221),
                accent_cyan: Color::Rgb(86, 182, 194),
                text: Color::Rgb(215, 218, 224),
                text_muted: Color::Rgb(157, 165, 180),
                dim: Color::Rgb(117, 125, 143),
                ok: Color::Rgb(152, 195, 121),
                warn: Color::Rgb(229, 192, 123),
                err: Color::Rgb(224, 108, 117),
                select_bg: Color::Rgb(58, 64, 77),
                ink_dark: Color::Rgb(33, 37, 43),
                logo_agent: Color::Rgb(97, 175, 239),
                logo_agent_sh: Color::Rgb(47, 85, 119),
                logo_mux: Color::Rgb(198, 120, 221),
                logo_mux_sh: Color::Rgb(99, 60, 111),
            },
            ThemeKind::GitHubDark => Theme {
                bg_canvas: Color::Rgb(13, 17, 23),
                bg_surface: Color::Rgb(1, 4, 9),
                bg_elevated: Color::Rgb(22, 27, 34),
                border_dim: Color::Rgb(48, 54, 61),
                border_focus: Color::Rgb(88, 166, 255),
                accent: Color::Rgb(88, 166, 255),
                accent_alt: Color::Rgb(188, 140, 255),
                accent_cyan: Color::Rgb(57, 197, 207),
                text: Color::Rgb(230, 237, 243),
                text_muted: Color::Rgb(157, 167, 179),
                dim: Color::Rgb(110, 118, 129),
                ok: Color::Rgb(63, 185, 80),
                warn: Color::Rgb(210, 153, 34),
                err: Color::Rgb(248, 81, 73),
                select_bg: Color::Rgb(31, 42, 61),
                ink_dark: Color::Rgb(13, 17, 23),
                logo_agent: Color::Rgb(88, 166, 255),
                logo_agent_sh: Color::Rgb(44, 83, 127),
                logo_mux: Color::Rgb(188, 140, 255),
                logo_mux_sh: Color::Rgb(94, 70, 128),
            },
            ThemeKind::AyuMirage => Theme {
                bg_canvas: Color::Rgb(31, 36, 48),
                bg_surface: Color::Rgb(25, 30, 42),
                bg_elevated: Color::Rgb(42, 49, 64),
                border_dim: Color::Rgb(61, 68, 85),
                border_focus: Color::Rgb(255, 204, 102),
                accent: Color::Rgb(255, 204, 102),
                accent_alt: Color::Rgb(212, 191, 255),
                accent_cyan: Color::Rgb(92, 207, 230),
                text: Color::Rgb(204, 202, 194),
                text_muted: Color::Rgb(154, 162, 177),
                dim: Color::Rgb(117, 126, 146),
                ok: Color::Rgb(186, 230, 126),
                warn: Color::Rgb(255, 173, 102),
                err: Color::Rgb(242, 135, 121),
                select_bg: Color::Rgb(51, 65, 94),
                ink_dark: Color::Rgb(25, 30, 42),
                logo_agent: Color::Rgb(255, 204, 102),
                logo_agent_sh: Color::Rgb(128, 102, 51),
                logo_mux: Color::Rgb(92, 207, 230),
                logo_mux_sh: Color::Rgb(46, 103, 115),
            },
            ThemeKind::Synthwave84 => Theme {
                bg_canvas: Color::Rgb(38, 35, 53),
                bg_surface: Color::Rgb(30, 26, 46),
                bg_elevated: Color::Rgb(52, 41, 79),
                border_dim: Color::Rgb(75, 63, 114),
                border_focus: Color::Rgb(255, 126, 219),
                accent: Color::Rgb(255, 126, 219),
                accent_alt: Color::Rgb(184, 147, 255),
                accent_cyan: Color::Rgb(54, 249, 246),
                text: Color::Rgb(244, 238, 253),
                text_muted: Color::Rgb(182, 177, 217),
                dim: Color::Rgb(123, 115, 169),
                ok: Color::Rgb(114, 241, 184),
                warn: Color::Rgb(254, 222, 93),
                err: Color::Rgb(254, 68, 80),
                select_bg: Color::Rgb(70, 52, 101),
                ink_dark: Color::Rgb(30, 26, 46),
                logo_agent: Color::Rgb(54, 249, 246),
                logo_agent_sh: Color::Rgb(27, 124, 123),
                logo_mux: Color::Rgb(255, 126, 219),
                logo_mux_sh: Color::Rgb(127, 63, 109),
            },
            ThemeKind::NightOwl => Theme {
                bg_canvas: Color::Rgb(1, 22, 39),
                bg_surface: Color::Rgb(1, 14, 26),
                bg_elevated: Color::Rgb(11, 41, 66),
                border_dim: Color::Rgb(29, 59, 83),
                border_focus: Color::Rgb(130, 170, 255),
                accent: Color::Rgb(130, 170, 255),
                accent_alt: Color::Rgb(199, 146, 234),
                accent_cyan: Color::Rgb(127, 219, 202),
                text: Color::Rgb(214, 222, 235),
                text_muted: Color::Rgb(139, 173, 193),
                dim: Color::Rgb(95, 126, 151),
                ok: Color::Rgb(173, 219, 103),
                warn: Color::Rgb(236, 196, 141),
                err: Color::Rgb(239, 83, 80),
                select_bg: Color::Rgb(29, 59, 83),
                ink_dark: Color::Rgb(1, 14, 26),
                logo_agent: Color::Rgb(127, 219, 202),
                logo_agent_sh: Color::Rgb(63, 110, 101),
                logo_mux: Color::Rgb(199, 146, 234),
                logo_mux_sh: Color::Rgb(99, 73, 117),
            },
            ThemeKind::AmberCrt => Theme {
                bg_canvas: Color::Rgb(18, 12, 4),
                bg_surface: Color::Rgb(10, 7, 2),
                bg_elevated: Color::Rgb(33, 23, 8),
                border_dim: Color::Rgb(74, 52, 16),
                border_focus: Color::Rgb(255, 176, 0),
                accent: Color::Rgb(255, 176, 0),
                accent_alt: Color::Rgb(255, 140, 26),
                accent_cyan: Color::Rgb(255, 209, 102),
                text: Color::Rgb(255, 216, 153),
                text_muted: Color::Rgb(200, 150, 60),
                dim: Color::Rgb(128, 96, 31),
                ok: Color::Rgb(215, 227, 90),
                warn: Color::Rgb(255, 210, 63),
                err: Color::Rgb(255, 92, 71),
                select_bg: Color::Rgb(51, 36, 10),
                ink_dark: Color::Rgb(10, 7, 2),
                logo_agent: Color::Rgb(255, 176, 0),
                logo_agent_sh: Color::Rgb(128, 88, 0),
                logo_mux: Color::Rgb(255, 140, 26),
                logo_mux_sh: Color::Rgb(128, 70, 13),
            },
            ThemeKind::Vesper => Theme {
                bg_canvas: Color::Rgb(16, 16, 16),
                bg_surface: Color::Rgb(10, 10, 10),
                bg_elevated: Color::Rgb(28, 28, 28),
                border_dim: Color::Rgb(52, 52, 52),
                border_focus: Color::Rgb(255, 199, 153),
                accent: Color::Rgb(255, 199, 153),
                accent_alt: Color::Rgb(153, 255, 228),
                accent_cyan: Color::Rgb(160, 196, 255),
                text: Color::Rgb(232, 232, 232),
                text_muted: Color::Rgb(160, 160, 160),
                dim: Color::Rgb(104, 104, 104),
                ok: Color::Rgb(153, 255, 228),
                warn: Color::Rgb(255, 199, 153),
                err: Color::Rgb(255, 128, 128),
                select_bg: Color::Rgb(42, 42, 42),
                ink_dark: Color::Rgb(16, 16, 16),
                logo_agent: Color::Rgb(255, 199, 153),
                logo_agent_sh: Color::Rgb(128, 100, 77),
                logo_mux: Color::Rgb(153, 255, 228),
                logo_mux_sh: Color::Rgb(77, 128, 114),
            },
            ThemeKind::GitHubLight => Theme {
                bg_canvas: Color::Rgb(255, 255, 255),
                bg_surface: Color::Rgb(246, 248, 250),
                bg_elevated: Color::Rgb(238, 241, 244),
                border_dim: Color::Rgb(208, 215, 222),
                border_focus: Color::Rgb(9, 105, 218),
                accent: Color::Rgb(9, 105, 218),
                accent_alt: Color::Rgb(130, 80, 223),
                accent_cyan: Color::Rgb(27, 124, 131),
                text: Color::Rgb(31, 35, 40),
                text_muted: Color::Rgb(89, 99, 110),
                dim: Color::Rgb(129, 139, 152),
                ok: Color::Rgb(26, 127, 55),
                warn: Color::Rgb(154, 103, 0),
                err: Color::Rgb(207, 34, 46),
                select_bg: Color::Rgb(221, 244, 255),
                ink_dark: Color::Rgb(255, 255, 255),
                logo_agent: Color::Rgb(9, 105, 218),
                logo_agent_sh: Color::Rgb(168, 205, 245),
                logo_mux: Color::Rgb(130, 80, 223),
                logo_mux_sh: Color::Rgb(207, 185, 244),
            },
            ThemeKind::CatppuccinLatte => Theme {
                bg_canvas: Color::Rgb(239, 241, 245),
                bg_surface: Color::Rgb(230, 233, 239),
                bg_elevated: Color::Rgb(220, 224, 232),
                border_dim: Color::Rgb(188, 192, 204),
                border_focus: Color::Rgb(136, 57, 239),
                accent: Color::Rgb(136, 57, 239),
                accent_alt: Color::Rgb(214, 51, 108),
                accent_cyan: Color::Rgb(4, 116, 154),
                text: Color::Rgb(76, 79, 105),
                text_muted: Color::Rgb(92, 95, 119),
                dim: Color::Rgb(124, 127, 147),
                ok: Color::Rgb(47, 125, 31),
                warn: Color::Rgb(154, 91, 0),
                err: Color::Rgb(210, 15, 57),
                select_bg: Color::Rgb(204, 208, 218),
                ink_dark: Color::Rgb(255, 255, 255),
                logo_agent: Color::Rgb(136, 57, 239),
                logo_agent_sh: Color::Rgb(201, 168, 245),
                logo_mux: Color::Rgb(30, 102, 245),
                logo_mux_sh: Color::Rgb(169, 196, 250),
            },
            ThemeKind::GruvboxLight => Theme {
                bg_canvas: Color::Rgb(251, 241, 199),
                bg_surface: Color::Rgb(242, 229, 188),
                bg_elevated: Color::Rgb(235, 219, 178),
                border_dim: Color::Rgb(213, 196, 161),
                border_focus: Color::Rgb(175, 58, 3),
                accent: Color::Rgb(175, 58, 3),
                accent_alt: Color::Rgb(143, 63, 113),
                accent_cyan: Color::Rgb(7, 102, 120),
                text: Color::Rgb(60, 56, 54),
                text_muted: Color::Rgb(80, 73, 69),
                dim: Color::Rgb(124, 111, 100),
                ok: Color::Rgb(95, 106, 14),
                warn: Color::Rgb(143, 89, 2),
                err: Color::Rgb(157, 0, 6),
                select_bg: Color::Rgb(224, 207, 160),
                ink_dark: Color::Rgb(251, 241, 199),
                logo_agent: Color::Rgb(175, 58, 3),
                logo_agent_sh: Color::Rgb(223, 169, 133),
                logo_mux: Color::Rgb(7, 102, 120),
                logo_mux_sh: Color::Rgb(147, 188, 192),
            },
        }
    }
}

/// Complete 24-bit color table consumed by the TUI renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub bg_canvas: Color,
    pub bg_surface: Color,
    pub bg_elevated: Color,
    pub border_dim: Color,
    pub border_focus: Color,
    pub accent: Color,
    pub accent_alt: Color,
    pub accent_cyan: Color,
    pub text: Color,
    pub text_muted: Color,
    pub dim: Color,
    pub ok: Color,
    pub warn: Color,
    pub err: Color,
    pub select_bg: Color,
    pub ink_dark: Color,
    pub logo_agent: Color,
    pub logo_agent_sh: Color,
    pub logo_mux: Color,
    pub logo_mux_sh: Color,
}

impl Default for Theme {
    fn default() -> Self {
        ThemeKind::default().palette()
    }
}

/// Returns the persistence path `~/.freemux/theme` (or `$FREEMUX_HOME/theme`).
pub fn theme_file_path() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("FREEMUX_HOME") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("theme"));
        }
    }
    crate::config::home_dir().map(|h| h.join(".freemux").join("theme"))
}

/// Where the TUI remembers the permission choice, next to the theme file.
pub fn permission_file_path() -> Option<PathBuf> {
    theme_file_path().map(|p| p.with_file_name("permission"))
}

/// Where the TUI remembers the memory mode, next to the theme file.
pub fn memory_mode_file_path() -> Option<PathBuf> {
    theme_file_path().map(|p| p.with_file_name("memory_mode"))
}

/// Loads the saved theme from disk, falling back to [`ThemeKind::TokyoNight`].
pub fn load_saved_theme() -> ThemeKind {
    theme_file_path()
        .map(|p| load_theme_from(&p))
        .unwrap_or_default()
}

/// Persists the selected theme to disk; errors are silently ignored so TUI UX never breaks.
pub fn save_theme(kind: ThemeKind) {
    if let Some(path) = theme_file_path() {
        let _ = save_theme_to(&path, kind);
    }
}

/// The mascot size is remembered next to the theme.
fn mascot_size_path() -> Option<std::path::PathBuf> {
    theme_file_path().map(|p| p.with_file_name("mascot_size"))
}

pub fn load_saved_mascot_size() -> Option<String> {
    mascot_size_path().and_then(|p| std::fs::read_to_string(p).ok())
}

/// Errors are ignored, as for the theme.
pub fn save_mascot_size(name: &str) {
    if let Some(path) = mascot_size_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, format!("{name}\n"));
    }
}

pub fn load_saved_run_options_open() -> Option<bool> {
    let path = theme_file_path().map(|p| p.with_file_name("run_options"))?;
    let raw = std::fs::read_to_string(path).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "open" | "true" | "1" => Some(true),
        "closed" | "false" | "0" => Some(false),
        _ => None,
    }
}

pub fn save_run_options_open(open: bool) {
    if let Some(path) = theme_file_path().map(|p| p.with_file_name("run_options")) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let val = if open { "open\n" } else { "closed\n" };
        let _ = std::fs::write(path, val);
    }
}

/// Loads a theme from an arbitrary file path, defaulting on missing/invalid content.
pub fn load_theme_from(path: &Path) -> ThemeKind {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| ThemeKind::from_slug(&raw))
        .unwrap_or_default()
}

/// Writes a theme slug to an arbitrary file path, creating parent directories if needed.
pub fn save_theme_to(path: &Path, kind: ThemeKind) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, format!("{}\n", kind.slug()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_cycles_and_roundtrips_slugs() {
        let mut cur = ThemeKind::TokyoNight;
        let mut visited = Vec::new();
        for _ in 0..ThemeKind::ALL.len() {
            visited.push(cur);
            let parsed = ThemeKind::from_slug(cur.slug()).expect("slug parses");
            assert_eq!(parsed, cur);
            cur = cur.cycle(true);
        }
        assert_eq!(cur, ThemeKind::TokyoNight);
        assert_eq!(visited.len(), 22);
        assert_eq!(ThemeKind::TokyoNight.cycle(false), ThemeKind::GruvboxLight);
        assert_eq!(ThemeKind::from_slug("unknown-theme"), None);
        assert_eq!(
            ThemeKind::from_slug("dracula-vivid"),
            Some(ThemeKind::DraculaVivid)
        );
        assert_eq!(
            ThemeKind::from_slug("matrix phosphor"),
            Some(ThemeKind::MatrixPhosphor)
        );
    }

    #[test]
    fn theme_persists_to_disk_and_reloads() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(".freemux").join("theme");
        assert_eq!(load_theme_from(&path), ThemeKind::TokyoNight);

        save_theme_to(&path, ThemeKind::CyberpunkObsidian).expect("save theme");
        assert_eq!(load_theme_from(&path), ThemeKind::CyberpunkObsidian);

        save_theme_to(&path, ThemeKind::GruvboxWarm).expect("overwrite theme");
        assert_eq!(load_theme_from(&path), ThemeKind::GruvboxWarm);
    }
}
