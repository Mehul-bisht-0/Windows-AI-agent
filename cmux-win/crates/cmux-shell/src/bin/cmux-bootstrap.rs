//! Prints the PowerShell bootstrap to stdout.
//!
//! Exists so the test suite and any packaging step read the bootstrap from the one place that owns
//! it, rather than keeping a copy that would drift from the shipping text.

fn main() {
    print!("{}", cmux_shell::powershell_bootstrap());
}
