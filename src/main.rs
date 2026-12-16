#![windows_subsystem = "windows"]

mod ddc;
mod display;
mod wmi;

fn main() {
    let displays: Vec<_> = ddc::enumerate().into_iter().chain(wmi::enumerate()).collect();
    let _ = displays;
}
