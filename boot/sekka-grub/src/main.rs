// SPDX-License-Identifier: GPL-3.0-or-later

fn main() {
    if let Err(error) = sekka_grub::run() {
        eprintln!("Refusing to install BIOS GRUB: {error:#}");
        std::process::exit(1);
    }
}
