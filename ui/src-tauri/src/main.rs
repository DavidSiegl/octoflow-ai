/// The app's entry: the CLI when started with arguments, else the window (`octoflow_ui_lib`'s crate doc). Its
/// `cfg(unix)` gates are left from a Windows build that is not meant to exist (TODO.md, "The desktop shell still
/// carries code for a Windows build").
fn main() {
    // A shell asking for completion is answered before anything else: the registration call has no arguments, so
    // cli() would take it for the window, and Tab must not pay for entering the user's shell (spec: shell-completion).
    #[cfg(unix)]
    octoflow_engine::cli::complete::answer_shell();
    // Before the window initialises GTK or WebKit and their threads, which the CLI must start ahead of.
    #[cfg(unix)]
    if let Some(cli) = octoflow_ui_lib::cli(std::env::args_os()) {
        cli.run()
    }
    octoflow_ui_lib::run()
}
