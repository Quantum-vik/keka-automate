//! The desktop window. Phase 9 builds the real views; until then it shows the version.

use rune::{AppSpec, Cx, El, col, text};

struct State;

fn view(_: &State, _: &mut Cx<State>) -> El {
    col()
        .w_full()
        .h_full()
        .center()
        .child(text(concat!("Auto-Keka ", env!("CARGO_PKG_VERSION"))))
}

/// Opens the window and runs until it closes.
pub fn run() {
    rune::run(AppSpec::new("Auto-Keka", (860.0, 760.0), || State, view));
}
