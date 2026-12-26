#![forbid(unsafe_code)]
mod assistant;
#[cfg(test)]
mod journeys;
mod model;
mod pi;
mod state;
mod store;
mod ui;
use rune::AppSpec;
use state::{Page, State};

fn initial() -> State {
    if std::env::args().any(|a| {
        matches!(
            a.as_str(),
            "--scene" | "--snap" | "--tree" | "--script" | "--trace" | "--list-scenes"
        )
    }) {
        State::sample()
    } else {
        State::load()
    }
}
fn main() {
    rune::run(AppSpec::<State> {
        setup: Some(assistant::setup),
        poll: Some(assistant::poll),
        min_size: Some((1000., 650.)),
        scenes: &[
            ("map", |_| {}),
            ("partial", |s| s.book.revisions[0].knowledge.partial = true),
            ("review", State::switch_rule),
            ("library", |s| s.go(Page::Library)),
            ("edit", |s| s.edit(Some(s.k().entries[0].clone()))),
            ("checks", |s| s.go(Page::Checks)),
            ("history", |s| {
                s.switch_rule();
                s.save();
                s.go(Page::History)
            }),
            ("share", |s| s.go(Page::Share)),
            ("ai", |s| s.go(Page::Assistant)),
        ],
        ..AppSpec::new("Knowledge Studio", (1250., 820.), initial, ui::view)
    })
}
