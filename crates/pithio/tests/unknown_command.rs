fn pithio(args: &[&str]) -> (Option<i32>, String, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_pithio")).args(args).output().unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap().replace("\r\n", "\n");
    (out.status.code(), text(out.stdout), text(out.stderr))
}

#[test]
fn a_mistyped_command_is_named_with_the_closest_one() {
    let expected =
        "pithio: unknown command 'dashbaord'. Did you mean 'dashboard'?\nRun 'pithio --help' to see all commands.\n";
    assert_eq!(pithio(&["dashbaord"]), (Some(2), String::new(), expected.into()));
}

#[test]
fn a_word_like_no_command_is_named_without_a_suggestion() {
    let expected = "pithio: unknown command 'frobnicate'\nRun 'pithio --help' to see all commands.\n";
    assert_eq!(pithio(&["frobnicate"]), (Some(2), String::new(), expected.into()));
}

#[test]
fn no_command_prints_the_full_help_on_stderr() {
    let (code, out, err) = pithio(&[]);
    assert_eq!((code, out.as_str()), (Some(2), ""));
    assert!(err.starts_with("pithio: shorter tool output for AI agents"), "{err}");
    assert!(err.contains("Set up\n"), "{err}");
}

#[test]
fn wrong_arguments_still_print_the_usage() {
    for args in [&["status", "extra"][..], &["codex-hook", "extra"], &["--hlep"]] {
        let (code, out, err) = pithio(args);
        assert_eq!((code, out.as_str()), (Some(2), ""), "{args:?}");
        assert!(err.starts_with("usage: pithio "), "{args:?}: {err}");
    }
}
