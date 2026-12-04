//! Screens: each `wl_output` the compositor has (version 4 is where they
//! have names, "DP-1"), and through xdg-output where each is and how big in
//! logical pixels. They come and go while the program runs: the registry
//! tells of them, and what is known of one is told to the app
//! (`Event::Outputs`) only once the compositor says it has said all of it.

use protocols::wayland::client::wl_output;
use protocols::xdg_output_v1::client::{self as xdg_output, zxdg_output_v1};

use super::{Event, State};

/// What the registry calls a screen's global.
pub(super) const INTERFACE: &str = "wl_output";

/// A screen, as the compositor last told of it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Output {
    /// What the compositor calls it ("DP-1", "eDP-1"), which stays the same
    /// while it is plugged in; what a layer surface is put on it by.
    pub name: String,
    /// Words for people ("Dell U2720Q (DP-1)").
    pub description: String,
    pub make: String,
    pub model: String,
    /// Where it is in the desktop, and how big, in logical pixels.
    pub position: (i32, i32),
    pub size: (i32, i32),
    /// Its mode, in physical pixels, and how many times a second it is shown.
    pub pixels: (i32, i32),
    pub refresh: f32,
    /// The whole scale the compositor gives it (a fractional one is said
    /// to each surface, not here).
    pub scale: i32,
    /// The library's `wl_output` of it, for what is put on a screen
    /// outside the library (`wl_output`).
    wl: Option<wl_output::WlOutput>,
}

impl Output {
    /// The screen's `wl_output`, the library's own, for a crate that puts
    /// a surface on it (a layer surface, a lock surface); `None` for one
    /// not told of by the compositor.
    pub fn wl_output(&self) -> Option<&wl_output::WlOutput> {
        self.wl.as_ref()
    }
}

pub(super) struct Screen {
    /// The registry's name for it, by which it is said to be gone.
    global: u32,
    pub output: wl_output::WlOutput,
    xdg: Option<zxdg_output_v1::ZxdgOutputV1>,
    pub info: Output,
    /// Whether xdg-output told where it is; else that is made from its
    /// mode and scale.
    logical: bool,
    /// Its first `done` has come: until then it is not told of.
    pub ready: bool,
}

/// wl_output 4 has names; xdg-output 3 has no `done` of its own.
const OUTPUT_VERSION: u32 = 4;

impl State {
    /// Binds the output the registry calls `global`.
    pub(super) fn add_output(&mut self, global: u32, version: u32) {
        let output: wl_output::WlOutput = self.registry.bind(global, version.min(OUTPUT_VERSION));
        let xdg = self.xdg_outputs.as_ref().map(|m| m.get_xdg_output(&output));
        self.screens.push(Screen {
            global,
            info: Output {
                scale: 1,
                wl: Some(output.clone()),
                ..Output::default()
            },
            output,
            xdg,
            logical: false,
            ready: false,
        });
    }

    pub(super) fn remove_output(&mut self, global: u32) {
        let Some(i) = self.screens.iter().position(|s| s.global == global) else {
            return;
        };
        let s = self.screens.remove(i);
        if let Some(x) = s.xdg {
            x.destroy();
        }
        if s.output.version() >= 3 {
            s.output.release();
        }
        if s.ready {
            self.events.push((0, Event::Outputs));
        }
    }

    fn screen(&mut self, global: u32) -> Option<&mut Screen> {
        self.screens.iter_mut().find(|s| s.global == global)
    }

    /// The compositor has said all there is of a screen for now.
    fn output_done(&mut self, global: u32) {
        if let Some(s) = self.screen(global) {
            if !s.logical && s.info.scale > 0 {
                s.info.size = (
                    s.info.pixels.0 / s.info.scale,
                    s.info.pixels.1 / s.info.scale,
                );
            }
            s.ready = true;
            self.events.push((0, Event::Outputs));
        }
    }
}

impl State {
    pub(super) fn output(&mut self, output: &wl_output::WlOutput, event: wl_output::Event) {
        let Some(global) = self
            .screens
            .iter()
            .find(|s| s.output == *output)
            .map(|s| s.global)
        else {
            return;
        };
        if let wl_output::Event::Done = event {
            return self.output_done(global);
        }
        let Some(s) = self.screen(global) else {
            return;
        };
        let o = &mut s.info;
        match event {
            wl_output::Event::Geometry {
                x, y, make, model, ..
            } => {
                if !s.logical {
                    o.position = (x, y);
                }
                o.make = make;
                o.model = model;
            }
            wl_output::Event::Mode {
                flags,
                width,
                height,
                refresh,
            } => {
                if flags.contains(wl_output::Mode::CURRENT) {
                    o.pixels = (width, height);
                    o.refresh = refresh as f32 / 1000.0;
                }
            }
            wl_output::Event::Scale { factor } => o.scale = factor.max(1),
            wl_output::Event::Name { name } => o.name = name,
            wl_output::Event::Description { description } => o.description = description,
            _ => {}
        }
    }

    pub(super) fn xdg_output(&mut self, event: xdg_output::Event) {
        let xdg_output::Event::ZxdgOutputV1(xdg, event) = event;
        let Some(s) = self
            .screens
            .iter_mut()
            .find(|s| s.xdg.as_ref() == Some(&xdg))
        else {
            return;
        };
        // Before version 3 what it says is done by a `done` of its own.
        if let zxdg_output_v1::Event::Done = event {
            if xdg.version() < 3 {
                let global = s.global;
                self.output_done(global);
            }
            return;
        }
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                s.logical = true;
                s.info.position = (x, y);
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                s.logical = true;
                s.info.size = (width, height);
            }
            // A wl_output older than 4 has its name only here.
            zxdg_output_v1::Event::Name { name } if s.info.name.is_empty() => s.info.name = name,
            zxdg_output_v1::Event::Description { description } if s.info.description.is_empty() => {
                s.info.description = description
            }
            _ => {}
        }
    }
}
