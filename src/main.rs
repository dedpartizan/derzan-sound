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
mod vocal_dsp;

fn main() {
    ui::init_dpi();
    if ui::check_single_instance() {
        for _ in 0..8 {
            if ui::activate_existing() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        return;
    }
    ui::run();
}
