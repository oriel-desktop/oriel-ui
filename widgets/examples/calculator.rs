//! A calculator: a display, and a grid of the components' buttons that
//! the keyboard presses as well (digits, + − × ÷, %, Enter or = for the
//! result, Backspace, Escape to clear). Each operation is done as it is
//! pressed, as a pocket calculator does, with no precedence. It draws its
//! own title bar (`Window::own_title_bar`), one with the window rather
//! than a strip the compositor puts on it, and its own rounded corners and
//! shadow, which its surface has room around the window for.
//! `cargo run -p oriel-ui-widgets --example calculator`

use oriel_ui::*;
use oriel_ui_lucide::{CALCULATOR, Icon, MINUS, X, icon};
use oriel_ui_widgets::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
}

impl Op {
    fn apply(self, a: f64, b: f64) -> f64 {
        match self {
            Op::Add => a + b,
            Op::Sub => a - b,
            Op::Mul => a * b,
            Op::Div => a / b,
        }
    }

    fn sign(self) -> &'static str {
        match self {
            Op::Add => "+",
            Op::Sub => "−",
            Op::Mul => "×",
            Op::Div => "÷",
        }
    }
}

/// What a button or key asks of the calculator.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Press {
    Digit(char),
    Dot,
    Op(Op),
    Equals,
    Clear,
    Back,
    Negate,
    Percent,
}

/// Everything the calculator knows. `entry` is what the display shows, as
/// typed or as worked out; `history` the line above it.
#[derive(Debug, Clone, PartialEq)]
struct Calc {
    entry: String,
    history: String,
    /// The left side of the operation waiting for its right side.
    acc: f64,
    op: Option<Op>,
    /// The next digit begins a new number rather than adding to this one.
    fresh: bool,
    /// The entry is a right side to use, not only what the last step left.
    operand: bool,
    /// The last operation and its right side, which = again repeats.
    last: Option<(Op, f64)>,
    error: bool,
}

impl Default for Calc {
    fn default() -> Self {
        Calc {
            entry: "0".into(),
            history: String::new(),
            acc: 0.0,
            op: None,
            fresh: true,
            operand: false,
            last: None,
            error: false,
        }
    }
}

/// How many digits an entry may have, and a result shows.
const DIGITS: usize = 15;

/// A number as the display shows it: to twelve significant digits, so that
/// 0.1 + 0.2 is 0.3, and in powers of ten when it is very big or small.
fn format_number(x: f64) -> String {
    if !x.is_finite() {
        return "Error".into();
    }
    if x == 0.0 {
        return "0".into();
    }
    let size = x.abs().log10().floor() as i32;
    if !(-9..DIGITS as i32).contains(&size) {
        let s = format!("{x:.8e}");
        let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
        return format!("{}e{exp}", trim(mantissa));
    }
    let decimals = (11 - size).clamp(0, 12) as usize;
    trim(&format!("{x:.decimals$}"))
}

/// A decimal without the zeros at its end, nor its point if nothing is after it.
fn trim(s: &str) -> String {
    let s = match s.contains('.') {
        true => s.trim_end_matches('0').trim_end_matches('.'),
        false => s,
    };
    match s {
        "-0" => "0".into(),
        s => s.into(),
    }
}

impl Calc {
    fn value(&self) -> f64 {
        self.entry.parse().unwrap_or(0.0)
    }

    /// Shows `x` as the result of a step, or the error if it has none.
    fn result(&mut self, x: f64) {
        self.entry = format_number(x);
        self.error = !x.is_finite();
        self.fresh = true;
    }

    fn press(&mut self, p: Press) {
        if self.error && p != Press::Back {
            *self = Calc::default();
            if matches!(p, Press::Op(_) | Press::Equals | Press::Clear) {
                return;
            }
        }
        match p {
            Press::Digit(d) => {
                if self.fresh || self.entry == "0" {
                    self.entry.clear();
                } else if self.entry.chars().filter(char::is_ascii_digit).count() >= DIGITS {
                    return;
                }
                self.entry.push(d);
                self.fresh = false;
                self.operand = true;
            }
            Press::Dot => {
                if self.fresh {
                    self.entry = "0".into();
                } else if self.entry.contains('.') {
                    return;
                }
                self.entry.push('.');
                self.fresh = false;
                self.operand = true;
            }
            Press::Op(op) => {
                // A second operation does the first: 2 + 3 × is 5 ×.
                if let Some(waiting) = self.op.filter(|_| self.operand) {
                    self.result(waiting.apply(self.acc, self.value()));
                    if self.error {
                        self.history.clear();
                        self.op = None;
                        return;
                    }
                }
                self.acc = self.value();
                self.op = Some(op);
                self.fresh = true;
                self.operand = false;
                self.history = format!("{} {}", format_number(self.acc), op.sign());
            }
            Press::Equals => {
                let (a, op, b) = match (self.op, self.last) {
                    // 5 + = is 5 + 5.
                    (Some(op), _) => {
                        let b = if self.operand { self.value() } else { self.acc };
                        (self.acc, op, b)
                    }
                    (None, Some((op, b))) => (self.value(), op, b),
                    (None, None) => return,
                };
                self.history = format!("{} {} {} =", format_number(a), op.sign(), format_number(b));
                self.result(op.apply(a, b));
                self.op = None;
                self.operand = false;
                self.last = Some((op, b));
            }
            Press::Clear => *self = Calc::default(),
            Press::Back => {
                if self.error {
                    *self = Calc::default();
                } else if !self.fresh {
                    self.entry.pop();
                    if matches!(self.entry.as_str(), "" | "-") {
                        self.entry = "0".into();
                    }
                }
            }
            Press::Negate => {
                if self.entry != "0" {
                    self.entry = match self.entry.strip_prefix('-') {
                        Some(rest) => rest.into(),
                        None => format!("-{}", self.entry),
                    };
                }
                self.operand = true;
            }
            Press::Percent => {
                // Of the left side when adding or taking away (200 + 10% is
                // 200 + 20), else of one.
                let of = match self.op {
                    Some(Op::Add | Op::Sub) => self.acc,
                    _ => 1.0,
                };
                self.result(of * self.value() / 100.0);
                self.operand = true;
            }
        }
    }
}

/// What a key typed or pressed asks, if anything.
fn press_of(k: &Key) -> Option<Press> {
    if k.mods.ctrl || k.mods.alt || k.mods.logo {
        return None;
    }
    let by_sym = [
        (Keysym::Return, Press::Equals),
        (Keysym::KP_Enter, Press::Equals),
        (Keysym::BackSpace, Press::Back),
        (Keysym::Escape, Press::Clear),
        (Keysym::Delete, Press::Clear),
    ];
    if let Some(&(_, p)) = by_sym.iter().find(|(s, _)| *s == k.sym) {
        return Some(p);
    }
    let mut chars = k.text.chars();
    let c = chars.next().filter(|_| chars.next().is_none())?;
    Some(match c {
        '0'..='9' => Press::Digit(c),
        '.' | ',' => Press::Dot,
        '+' => Press::Op(Op::Add),
        '-' => Press::Op(Op::Sub),
        '*' | 'x' | 'X' => Press::Op(Op::Mul),
        '/' => Press::Op(Op::Div),
        '%' => Press::Percent,
        '=' => Press::Equals,
        _ => return None,
    })
}

/// The buttons, row by row: what each shows, does, and which variant it is.
const KEYS: [[(&str, Press, Variant); 4]; 5] = {
    use Press::*;
    use Variant::{Danger as D, Plain as P, Primary as A};
    [
        [
            ("AC", Clear, D),
            ("⌫", Back, P),
            ("%", Percent, P),
            ("÷", Op(self::Op::Div), P),
        ],
        [
            ("7", Digit('7'), P),
            ("8", Digit('8'), P),
            ("9", Digit('9'), P),
            ("×", Op(self::Op::Mul), P),
        ],
        [
            ("4", Digit('4'), P),
            ("5", Digit('5'), P),
            ("6", Digit('6'), P),
            ("−", Op(self::Op::Sub), P),
        ],
        [
            ("1", Digit('1'), P),
            ("2", Digit('2'), P),
            ("3", Digit('3'), P),
            ("+", Op(self::Op::Add), P),
        ],
        [
            ("±", Negate, P),
            ("0", Digit('0'), P),
            (".", Dot, P),
            ("=", Equals, A),
        ],
    ]
};

/// One of the title bar's buttons: an icon on a round face that shows only
/// under the pointer, in `hover`.
fn bar_button(
    glyph: Icon,
    hover: fn(&Theme) -> (Color, Color),
    on_click: impl Fn() + 'static,
) -> El<kind::Div> {
    let theme = theme();
    row()
        .size(26.0, 26.0)
        .center()
        .radius(13.0)
        .hover(move |l| {
            let (face, ink) = theme.with(hover);
            l.background(face).color(ink)
        })
        .focus(Focus::Never)
        .on_click(move |_| on_click())
        // A press that moves stays the button's, rather than moving the window.
        .on_drag(|_| {})
        .child(icon(glyph).size(14.0, 14.0))
}

/// The window's title bar: dragged, it moves the window, double-clicked it
/// is maximized or put back; faint while another window is the one in use.
fn title_bar(win: WindowRef) -> El<kind::Div> {
    let theme = theme();
    row()
        .h(38.0)
        .no_shrink()
        .padding(from_theme(|t| Edges::x(t.pad)))
        .gap(from_theme(|t| t.gap_small))
        .items_center()
        .color(move || {
            let active = win.state().active;
            theme.with(|t| if active { t.text_dim } else { t.text_faint })
        })
        .on_click(move |c| {
            if c.count == 2 {
                win.set_maximized(!win.state().maximized);
            }
        })
        .on_drag(move |d| {
            if d.phase == Phase::Start {
                win.start_move();
            }
        })
        .child(icon(CALCULATOR).size(14.0, 14.0))
        .child(
            text("Calculator")
                .nowrap()
                .grow()
                .font_size(from_theme(|t| t.text_small)),
        )
        .child(bar_button(
            MINUS,
            |t| (t.hover(), t.text),
            move || win.minimize(),
        ))
        .child(bar_button(
            X,
            |t| (t.danger, t.accent_text),
            move || win.ask_close(),
        ))
}

fn view() -> El<kind::Div> {
    let win = current_window().expect("made as a window's view");
    // The bar is left out where the compositor decorates the window all
    // the same, and while it is fullscreen.
    let bar = memo(move || {
        let s = win.state();
        !s.decorated && !s.fullscreen
    });
    // Its corners rounded and a shadow under it while it floats: not
    // while it fills the screen, nor where the compositor frames it.
    let floating = memo(move || {
        let s = win.state();
        bar.get() && !s.maximized
    });
    let app = theme();
    let calc = signal(Calc::default());
    let press = move |p: Press| calc.update(|c| c.press(p));
    let entry = memo(move || calc.with(|c| c.entry.clone()));
    let history = memo(move || calc.with(|c| c.history.clone()));
    // The operation waiting for its right side is lit on its button.
    let waiting = memo(move || calc.with(|c| c.op.filter(|_| !c.operand)));

    let display = col()
        .padding(from_theme(|t| Edges::xy(t.pad_large, t.pad)))
        .gap(from_theme(|t| t.gap_small))
        .radius(from_theme(|t| t.radius))
        .background(from_theme(|t| t.surface))
        .shadow(from_theme(|t| {
            Shadow::new(
                0.0,
                1.0,
                3.0,
                Color::BLACK.alpha(if t.dark { 0.5 } else { 0.15 }),
            )
            .inset()
        }))
        .child(
            text(move || match history.get() {
                h if h.is_empty() => " ".into(),
                h => h,
            })
            .nowrap()
            .ellipsis(Ellipsis::Start)
            .align(TextAlign::End)
            .font_size(from_theme(|t| t.text_normal))
            .color(from_theme(|t| t.text_dim)),
        )
        .child(
            text(entry)
                .nowrap()
                .ellipsis(Ellipsis::Start)
                .align(TextAlign::End)
                .selectable()
                .font_size(move || {
                    if entry.with(String::len) > 11 {
                        28.0
                    } else {
                        40.0
                    }
                })
                .font_weight(300),
        );

    let keys = || {
        grid()
            .w(part(1.0))
            .h(part(1.0))
            .columns([Track::fr(1.0); 4])
            .rows([Track::fr(1.0); 5])
            .gap(from_theme(|t| t.gap))
    };
    let keys = move || {
        KEYS.iter()
            .flatten()
            .fold(keys(), |keys, &(label, p, variant)| {
                let variant = move || match p {
                    Press::Op(op) if waiting.get() == Some(op) => Variant::Primary,
                    _ => variant,
                };
                // Each button is made again when it changes variant, which only the
                // operations do.
                keys.child(dynamic(move || {
                    button(label)
                        .variant(variant())
                        .on_click(move || press(p))
                        .el()
                        .grow()
                        .h(part(1.0))
                        // The keyboard is the calculator's, not a button's: keys go
                        // to the column's `on_key` with nothing focused.
                        .focus(Focus::Never)
                }))
            })
    };

    let body = col()
        .grow()
        .padding(from_theme(|t| Edges::all(t.pad_large)))
        .gap(from_theme(|t| t.gap))
        .child(display)
        // The buttons' labels larger than the theme's text.
        .child(col().grow().child(with_theme(
            move || {
                let mut t = app.get();
                t.text_normal *= 1.4;
                t
            },
            keys,
        )));

    col()
        .color(from_theme(|t| t.text))
        .h(part(1.0))
        .background(from_theme(|t| t.background))
        .radius(move || if floating.get() { 12.0 } else { 0.0 })
        // A rim a little lighter than the window, as light catches its
        // edge: opaque, since a border is drawn on its own rather than over
        // the background, and a translucent one would leave the edge of
        // the window to show through it.
        .border(1.0, move || match floating.get() {
            true => app.with(|t| t.background.mix(t.text, if t.dark { 0.12 } else { 0.08 })),
            false => Color::TRANSPARENT,
        })
        .shadows(move || match floating.get() {
            true => app.with(|t| {
                let a = if t.dark { 1.0 } else { 0.5 };
                Shadows::from([
                    Shadow::new(0.0, 1.0, 3.0, Color::BLACK.alpha(0.3 * a)),
                    Shadow::new(0.0, 10.0, 28.0, Color::BLACK.alpha(0.5 * a)),
                ])
            }),
            false => Shadows::default(),
        })
        .on_key(move |k| match press_of(k) {
            Some(p) => {
                press(p);
                true
            }
            None => false,
        })
        .child(show(move || bar.get(), move || title_bar(win)))
        .child(body)
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("Calculator")
                .app_id("oriel-ui-calculator")
                .size(320.0, 500.0)
                .min_size(260.0, 400.0)
                .own_title_bar(),
            view,
        )
        .run()
}
