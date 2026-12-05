#![windows_subsystem = "windows"]

mod audio;
mod d2d;
mod lyrics;
mod metadata;
mod morph;
mod onboarding;
mod online;
mod pill;
mod studio;
mod sync;
mod ui;
mod updater;

fn main() {
    ui::init_dpi();
    if ui::check_single_instance() && ui::activate_existing() {
        return;
    }
    ui::run();
}
