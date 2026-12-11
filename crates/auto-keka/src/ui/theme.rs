#![allow(
    clippy::unreadable_literal,
    reason = "colours are written as DESIGN.md writes them, #rrggbb"
)]

use rune::color::srgb_decode;
use rune::{Color, Family, Shadow, TextStyle};
use rune_kit::{FieldMetrics, Kit, PaletteFocus, PaletteSeed, StateColors};

const CONDENSED: Family = Family::Named(
    "Bahnschrift, Avenir Next Condensed, Roboto Condensed, Nimbus Sans Narrow, \
     Liberation Sans Narrow, Arial Narrow, DejaVu Sans Condensed",
);
const UI_SANS: Family = Family::Named(
    "Segoe UI Variable Text, Segoe UI, Adwaita Sans, Cantarell, Noto Sans, Ubuntu, Liberation Sans",
);

pub const DISPLAY: TextStyle = TextStyle::new(40.0, 700.0)
    .family(CONDENSED)
    .lh(42.0)
    .features("'tnum' 1");
pub const HEADLINE: TextStyle = TextStyle::new(34.0, 700.0)
    .family(CONDENSED)
    .lh(37.0)
    .features("'tnum' 1");
pub const TITLE: TextStyle = TextStyle::new(26.0, 700.0)
    .family(CONDENSED)
    .lh(30.0)
    .features("'tnum' 1");
pub const NUMERAL_SMALL: TextStyle = TextStyle::new(18.0, 700.0)
    .family(CONDENSED)
    .features("'tnum' 1");
pub const WORDMARK: TextStyle = TextStyle::new(19.0, 700.0).family(CONDENSED);
pub const SECTION: TextStyle = TextStyle::new(15.0, 700.0).family(UI_SANS);
pub const BODY: TextStyle = TextStyle::new(14.0, 400.0).family(UI_SANS).lh(20.0);
pub const LEGEND: TextStyle = TextStyle::new(13.0, 400.0).family(UI_SANS);
pub const SMALL: TextStyle = TextStyle::new(12.5, 400.0)
    .family(UI_SANS)
    .features("'tnum' 1");
pub const SMALL_STRONG: TextStyle = TextStyle::new(12.5, 600.0).family(UI_SANS);
pub const CODE: TextStyle = TextStyle::new(12.0, 400.0).mono().lh(20.0);
pub const BODY_STRONG: TextStyle = TextStyle::new(14.0, 600.0).family(UI_SANS).lh(20.0);
pub const LABEL: TextStyle = TextStyle::new(13.0, 600.0).family(UI_SANS);
pub const MONO: TextStyle = TextStyle::new(15.0, 400.0).mono();

pub const RADIUS: f32 = 8.0;
pub const FIELD_RADIUS: f32 = 6.0;
pub const SHEET_RADIUS: f32 = 12.0;
pub const HAIRLINE: f32 = 1.0;
pub const FIELD_HEIGHT: f32 = 40.0;
pub const FIRST_RUN_FIELD_HEIGHT: f32 = 44.0;

// DESIGN.md's tokens. The kit carries the roles its components read; the rest sit beside it.
#[derive(Clone, Debug)]
pub struct Theme {
    pub kit: Kit,
    pub band: Color,
    pub band_hover: Color,
    pub cell: Color,
    pub quiet_strip: Color,
    pub fail_fill: Color,
    pub scrim: Color,
    // The one exception to the red rule: the desktop's own close-button convention.
    pub close_hover: Color,
}

fn srgb(rgb: u32) -> Color {
    let [_, red, green, blue] = rgb.to_be_bytes();
    let channel = |byte: u8| srgb_decode(f32::from(byte) / 255.0);
    Color {
        r: channel(red),
        g: channel(green),
        b: channel(blue),
        a: 1.0,
    }
}

fn status_colors(wash: Color, ink: Color, mark: Color) -> StateColors {
    StateColors {
        bg: wash,
        fg: ink,
        border: mark,
        icon: mark,
    }
}

impl Theme {
    #[must_use]
    pub fn for_appearance(is_dark: bool) -> Self {
        if is_dark { Self::dark() } else { Self::light() }
    }

    fn light() -> Self {
        let palette = Tokens {
            paper: srgb(0xffffff),
            board: srgb(0xf1f3f7),
            ink: srgb(0x17191f),
            ink_2: srgb(0x4f5665),
            ink_3: srgb(0x687083),
            rule: srgb(0xdde1e8),
            rule_2: srgb(0xc3c8d2),
            blue: srgb(0x2a39a8),
            blue_soft: srgb(0xe9ecfa),
            primary: srgb(0x2a39a8),
            primary_hover: srgb(0x22308f),
            red: srgb(0xc3202b),
            red_soft: srgb(0xfcebec),
            amber: srgb(0x8f5300),
            amber_mark: srgb(0xb87700),
            amber_soft: srgb(0xfdf3e1),
        };
        Theme {
            kit: palette.into_kit(),
            band: srgb(0x2a39a8),
            band_hover: Color::WHITE.alpha(0.16),
            cell: srgb(0xe3e6ee),
            quiet_strip: srgb(0xeef0f3),
            fail_fill: srgb(0xc3202b),
            scrim: srgb(0x101424).alpha(0.45),
            close_hover: srgb(0xc42b1c),
        }
    }

    fn dark() -> Self {
        let palette = Tokens {
            paper: srgb(0x16181d),
            board: srgb(0x1e2128),
            ink: srgb(0xeceef3),
            ink_2: srgb(0xaeb4c0),
            ink_3: srgb(0x8f96a4),
            rule: srgb(0x2b2f38),
            rule_2: srgb(0x3d424e),
            blue: srgb(0x9aa8ff),
            blue_soft: srgb(0x9aa8ff).alpha(0.13),
            primary: srgb(0x4252d6),
            primary_hover: srgb(0x5162e6),
            red: srgb(0xff7279),
            red_soft: srgb(0xff7279).alpha(0.13),
            amber: srgb(0xf2b24c),
            amber_mark: srgb(0xf2b24c),
            amber_soft: srgb(0xf2b24c).alpha(0.12),
        };
        Theme {
            kit: palette.into_kit(),
            band: srgb(0x1f2a74),
            band_hover: Color::WHITE.alpha(0.14),
            cell: srgb(0x2b2f39),
            quiet_strip: srgb(0x23262e),
            fail_fill: srgb(0xb3232d),
            scrim: Color::BLACK.alpha(0.55),
            close_hover: srgb(0xc42b1c),
        }
    }
}

struct Tokens {
    paper: Color,
    board: Color,
    ink: Color,
    ink_2: Color,
    ink_3: Color,
    rule: Color,
    rule_2: Color,
    blue: Color,
    blue_soft: Color,
    primary: Color,
    primary_hover: Color,
    red: Color,
    red_soft: Color,
    amber: Color,
    amber_mark: Color,
    amber_soft: Color,
}

impl Tokens {
    fn into_kit(self) -> Kit {
        let seed = PaletteSeed {
            bg: self.paper,
            fg: self.ink,
            accent: self.primary,
        };
        let mut kit = Kit::from_palette_focus(seed, PaletteFocus::Custom(self.blue));
        let palette = &mut kit.c;
        palette.layer_01 = self.board;
        palette.text_muted = self.ink_2;
        palette.text_faint = self.ink_3;
        palette.icon_muted = self.ink_2;
        palette.icon_faint = self.ink_3;
        palette.border_muted = self.rule;
        palette.border_base = self.rule;
        palette.border_strong = self.rule_2;
        palette.text_accent = self.blue;
        palette.icon_accent = self.blue;
        palette.hover = self.board;
        palette.pressed = self.blue_soft;
        palette.submit_hover = self.primary_hover;
        palette.info = status_colors(self.blue_soft, self.ink, self.blue);
        palette.danger = status_colors(self.red_soft, self.red, self.red);
        palette.warning = status_colors(self.amber_soft, self.amber, self.amber_mark);
        let stroke = Shadow {
            spread: HAIRLINE,
            color: self.rule_2,
            ..Shadow::default()
        };
        kit.elevation = kit.elevation.with_input(vec![stroke]);
        kit.ring = None;
        kit.metrics.field = Some(FieldMetrics {
            height: FIELD_HEIGHT,
            large_height: FIRST_RUN_FIELD_HEIGHT,
            padding_x: 11.0,
            radius: FIELD_RADIUS,
            focus_width: HAIRLINE,
            focus_offset: -HAIRLINE,
        });
        kit
    }
}
