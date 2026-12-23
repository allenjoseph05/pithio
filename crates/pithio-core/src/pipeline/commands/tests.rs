use super::test_runs::squeeze_rule;
use super::{diagnostics, tests};

#[test]
fn separator_runs_are_cut_and_other_lines_are_left_alone() {
    let wide = format!("{} test session starts {}", "=".repeat(200), "=".repeat(200));
    assert_eq!(squeeze_rule(&wide).as_deref(), Some("========== test session starts =========="));
    assert_eq!(squeeze_rule(&"-".repeat(80)).as_deref(), Some("----------"));
    assert_eq!(squeeze_rule("===== short ====="), None);
    assert_eq!(squeeze_rule(&format!("E   assert '{}' == 'x'", "-".repeat(40))), None);
    assert_eq!(squeeze_rule(&format!("-{}", "x".repeat(40))), None);
    let mut t = format!("{} test session starts {}\n", "=".repeat(150), "=".repeat(150));
    for i in 0..30 {
        t.push_str(&format!("tests/test_a.py::test_{i} PASSED\n"));
    }
    t.push_str(&format!("{} 30 passed in 0.1s {}\n", "=".repeat(150), "=".repeat(150)));
    let (out, note) = tests(&t).unwrap();
    assert!(out.contains("========== 30 passed in 0.1s ==========") && !out.contains(&"=".repeat(11)), "{out}");
    assert!(note.contains("2 separator lines"), "{note}");
}

fn warn(item: &str, line: usize) -> String {
    format!("warning: this function could have a `#[must_use]` attribute\n  --> src/lib.rs:{line}:5\n   |\n{line} | pub fn {item}() -> u8 {{ 1 }}\n   |     ^^^^\n   = help: add the attribute\n\n")
}

#[test]
fn a_failing_go_test_looping_over_values_keeps_every_distinct_line() {
    let mut t = String::from("=== RUN   TestOk\n--- PASS: TestOk (0.00s)\n=== RUN   TestVersion6\n");
    for i in 0..400 {
        t.push_str(&format!("    version6_test.go:{}: got {}, want version 6\n", 40 + i % 9, i));
    }
    t.push_str("    version6_test.go:88: unexpected nil clock\n--- FAIL: TestVersion6 (0.01s)\nFAIL\nFAIL\texample.com/uuid\t0.2s\nFAIL\n");
    let (out, note) = tests(&t).unwrap();
    assert!(out.contains("got 0, want version 6") && out.contains("got 399, want version 6"), "first and last kept");
    assert!(out.contains("[... 393 more lines like the ones above, with other numbers]"), "{out}");
    assert!(out.contains("unexpected nil clock") && out.contains("--- FAIL: TestVersion6"), "another shape is kept");
    assert!(
        note.contains("393 lines of a failing test") && !note.contains("output and summaries kept in full"),
        "{note}"
    );
    let short = t.lines().take(14).collect::<Vec<_>>().join("\n") + "\n--- FAIL: TestVersion6 (0.01s)\n";
    assert!(!tests(&short).map(|(o, _)| o.contains("more lines like")).unwrap_or(false));
}

#[test]
fn text_after_a_repeated_warning_is_kept() {
    let text = format!(
        "{}{}For more information about this error, try `rustc --explain E0554`.\n{}",
        warn("a", 3),
        warn("b", 9),
        "warning: `demo` (lib) generated 2 warnings\n"
    );
    let (body, _) = diagnostics(&text).expect("repeated warnings are grouped");
    assert!(body.contains("For more information about this error, try `rustc --explain E0554`."), "{body}");
    assert!(body.contains("generated 2 warnings"));
    assert_eq!(body.matches("= help: add the attribute").count(), 1);
}

fn run_tests(text: &str) -> String {
    assert_eq!(super::kind(text), Some("tests"), "not recognised: {text}");
    tests(text).expect("passing records removed").0
}

#[test]
fn go_test_keeps_failures_and_their_run_lines() {
    let text = "=== RUN   TestA\n--- PASS: TestA (0.00s)\n=== RUN   TestB\n    b_test.go:12: got 4, want 3\n\
                --- FAIL: TestB (0.00s)\n=== RUN   TestC\n=== PAUSE TestC\n=== CONT  TestC\n    c_test.go:3: note\n\
                --- PASS: TestC (0.01s)\nFAIL\nFAIL\texample.com/pkg\t0.02s\nok  \texample.com/other\t0.01s\n";
    let body = run_tests(text);
    for keep in [
        "=== RUN   TestB",
        "b_test.go:12: got 4, want 3",
        "--- FAIL: TestB (0.00s)",
        "c_test.go:3: note",
        "FAIL\texample.com/pkg\t0.02s",
        "ok  \texample.com/other\t0.01s",
    ] {
        assert!(body.contains(keep), "{keep} missing: {body}");
    }
    assert!(!body.contains("--- PASS") && !body.contains("TestA") && !body.contains("=== PAUSE"), "{body}");
}

#[test]
fn jest_vitest_ctest_drop_only_passing_records() {
    let jest = "PASS test/a.test.js\nPASS test/b.test.js\nFAIL test/c.test.js\n  ● sum › adds\n\n    expect(received).toBe(expected)\n\
                \n      at Object.<anonymous> (test/c.test.js:4:20)\n\nTest Suites: 1 failed, 2 passed, 3 total\nTests:       1 failed, 9 passed, 10 total\n";
    let body = run_tests(jest);
    assert!(
        !body.contains("PASS test/a.test.js")
            && body.contains("FAIL test/c.test.js")
            && body.contains("c.test.js:4:20")
    );
    let vitest = " ✓ test/a.test.ts (4 tests) 3ms\n ❯ test/b.test.ts (2 tests | 1 failed) 5ms\n     × adds 2ms\n\n\
                  FAIL  test/b.test.ts > adds\nAssertionError: expected 3 to be 4\n ❯ test/b.test.ts:7:15\n\n Test Files  1 failed | 1 passed (2)\n      Tests  1 failed | 5 passed (6)\n";
    let body = run_tests(vitest);
    assert!(!body.contains("✓ test/a.test.ts") && body.contains("× adds") && body.contains("b.test.ts:7:15"));
    let ctest = "Test project /p/build\n    Start 1: a\n1/2 Test #1: a ................   Passed    0.01 sec\n    Start 2: b\n\
                 2/2 Test #2: b ................***Failed    0.02 sec\nb.c:9:test_b:FAIL: Expected 1 Was 2\n\n50% tests passed, 1 tests failed out of 2\n";
    let body = run_tests(ctest);
    assert!(
        !body.contains("Passed    0.01")
            && !body.contains("Start 1")
            && body.contains("***Failed")
            && body.contains("50% tests passed")
    );
}

#[test]
fn gradle_keeps_failures_and_the_failed_task() {
    let text = "Welcome to Gradle 9.3.1!\n\nHere are the highlights:\n - x\n\nFor more details see https://docs.gradle.org\n\n\
                > Task :compileJava\n> Task :processResources NO-SOURCE\n> Task :test\n\nATest > adds() FAILED\n    \
                org.opentest4j.AssertionFailedError at ATest.java:9\n\n1 tests completed, 1 failed\n\n> Task :test FAILED\n\n\
                FAILURE: Build failed with an exception.\n\n* What went wrong:\nExecution failed for task ':test'.\n\n\
                * Try:\n> Run with --scan to get full insights.\n\nBUILD FAILED in 7s\n";
    assert_eq!(super::kind(text), Some("gradle"));
    let (body, _) = super::gradle(text).unwrap();
    for keep in [
        "ATest > adds() FAILED",
        "ATest.java:9",
        "1 tests completed, 1 failed",
        "> Task :test FAILED",
        "Execution failed for task ':test'.",
        "BUILD FAILED in 7s",
    ] {
        assert!(body.contains(keep), "{keep} missing: {body}");
    }
    assert!(!body.contains("Welcome") && !body.contains("> Task :compileJava") && !body.contains("--scan"), "{body}");
}

#[test]
fn terraform_names_every_folded_instance() {
    let block = |i: usize| {
        format!("  # null_resource.step[{i}] will be created\n  + resource \"null_resource\" \"step\" {{\n      \
                                    + id       = (known after apply)\n      + triggers = {{\n          + \"step\" = \"{i}\"\n        }}\n    }}\n")
    };
    let blocks: Vec<String> = (0..5).map(block).collect();
    let text = format!(
        "Terraform will perform the following actions:\n\n{}\nPlan: 5 to add, 0 to change, 0 to destroy.\n",
        blocks.join("\n")
    );
    assert_eq!(super::kind(&text), Some("terraform"));
    let (body, _) = super::terraform(&text).unwrap();
    assert!(
        body.contains("# null_resource.step[0] will be created")
            && body.contains("# null_resource.step[4] will be created")
    );
    assert!(body.contains("3 more, same as the block above apart from numbers: null_resource.step[1], null_resource.step[2], null_resource.step[3]"), "{body}");
    assert!(!body.contains("\"step\" = \"2\"") && body.contains("Plan: 5 to add"), "{body}");
    let apply = "a.b[0]: Creating...\na.b[1]: Creating...\na.b[0]: Creation complete after 0s [id=1]\na.b[1]: Still creating... [10s elapsed]\n\
                 a.b[1]: Creation complete after 12s [id=2]\nc.d: Creating...\n\nError: boom\n";
    let (body, _) = super::terraform(apply).unwrap();
    assert!(
        !body.contains("a.b[0]: Creating...")
            && !body.contains("Still creating")
            && body.contains("c.d: Creating...")
            && body.contains("Error: boom")
    );
}

#[test]
fn docker_build_keeps_failed_steps_and_warnings() {
    let h = "0".repeat(64);
    let text = format!("#4 [1/3] FROM docker.io/library/alpine\n#4 sha256:{h} 0B / 3.63MB 0.2s\n#4 sha256:{h} 3.63MB / 3.63MB 0.8s done\n\
                        #4 DONE 1.3s\n\n#6 [2/3] RUN apk add jq\n#6 0.30 (1/2) Installing oniguruma\n#6 0.31 WARNING: opening x: No such file\n\
                        #6 DONE 0.4s\n\n#9 [3/3] RUN sh ./build.sh\n#9 0.307 step fetch: ok\n#9 ERROR: process did not complete successfully: exit code: 3\n");
    assert_eq!(super::kind(&text), Some("docker-build"));
    let (body, _) = super::docker_build(&text).unwrap();
    assert!(!body.contains("0B / 3.63MB") && !body.contains("Installing oniguruma"), "{body}");
    for keep in
        ["3.63MB / 3.63MB 0.8s done", "WARNING: opening x", "#9 0.307 step fetch: ok", "exit code: 3", "#6 DONE 0.4s"]
    {
        assert!(body.contains(keep), "{keep} missing: {body}");
    }
}

#[test]
fn runner_frames_go_but_throw_site_and_project_frames_stay() {
    let java = "org.opentest4j.AssertionFailedError: expected: <1> but was: <2>\n\
                \tat org.junit.jupiter.api.AssertionFailureBuilder.build(AssertionFailureBuilder.java:151)\n\
                \tat org.example.MoneyTest.adds(MoneyTest.java:42)\n\
                \tat java.base/jdk.internal.reflect.DirectMethodHandleAccessor.invoke(DirectMethodHandleAccessor.java:103)\n\
                \tat java.base/java.lang.reflect.Method.invoke(Method.java:580)\n\
                \tat org.junit.platform.commons.util.ReflectionUtils.invokeMethod(ReflectionUtils.java:767)\n\
                \tat java.base/java.util.ArrayList.forEach(ArrayList.java:1596)\n\
                Caused by: java.lang.IllegalStateException: boom\n\
                \tat java.base/java.util.ArrayList.forEach(ArrayList.java:1596)\n";
    let (body, ..) = super::runner_noise(java).unwrap();
    for keep in [
        "AssertionFailedError: expected: <1> but was: <2>",
        "AssertionFailureBuilder.build(AssertionFailureBuilder.java:151)",
        "MoneyTest.adds(MoneyTest.java:42)",
        "\t... 4 test-runner frames omitted (pithio)",
        "Caused by: java.lang.IllegalStateException: boom",
        "\tat java.base/java.util.ArrayList.forEach(ArrayList.java:1596)",
    ] {
        assert!(body.contains(keep), "{keep} missing: {body}");
    }
    assert!(!body.contains("Method.invoke"), "{body}");
    let dotnet = "failed T.A (3ms)\n  Assert.Equal() Failure: Values differ\nExpected: 2\nActual:   0\n  from C:\\t\\T.dll (net10.0|x64)\n\
                  \x20 Assert.Equal() Failure: Values differ\n  Expected: 2\n  Actual:   0\n    at T.A() in C:\\t\\A.cs:75\n\
                  \x20   at System.Reflection.MethodBaseInvoker.InterpretedInvoke_Method(Object obj, IntPtr* args)\n\
                  failed T.B (1ms)\n  Assert.True() Failure\n  from C:\\t\\T.dll (net10.0|x64)\n  Assert.True() Failure\n    at T.B() in C:\\t\\B.cs:9\n";
    let (body, ..) = super::runner_noise(dotnet).unwrap();
    assert_eq!(body.matches("Values differ").count(), 1, "{body}");
    assert_eq!(body.matches("from C:\\t\\T.dll").count(), 1, "{body}");
    assert!(
        body.contains("A.cs:75")
            && body.contains("B.cs:9")
            && body.contains("failed T.B")
            && !body.contains("MethodBaseInvoker"),
        "{body}"
    );
}

#[test]
fn build_noise_keeps_results_and_the_last_snapshot() {
    let mvn = "[INFO] Scanning for projects...\n[INFO] \n[INFO] -----------------< com.x:app >------------------\n\
               [INFO] Building app 1.0\n[INFO] --- compiler:3.14.1:compile (default-compile) @ app ---\n\
               [INFO] Recompiling the module because of changed source code.\n[INFO] Compiling 3 source files with javac\n\
               [ERROR] /p/A.java:[7,30] incompatible types\n[WARNING] deprecated API\n[INFO] Tests run: 4, Failures: 1\n\
               [INFO] ------------------------------------------------------------------------\n[INFO] BUILD FAILURE\n";
    let (body, ..) = super::build_noise(mvn).unwrap();
    for keep in [
        "Building app 1.0",
        "[ERROR] /p/A.java:[7,30] incompatible types",
        "[WARNING] deprecated API",
        "Tests run: 4, Failures: 1",
        "BUILD FAILURE",
        "-----< com.x:app >-----",
    ] {
        assert!(body.contains(keep), "{keep} missing: {body}");
    }
    assert!(!body.contains("Compiling 3 source") && !body.contains("--- compiler"), "{body}");
    let pnpm = ".../p | Progress: resolved 1, reused 0, downloaded 0, added 0\n.../p | +306 ++++\n\
                .../p | Progress: resolved 306, reused 306, downloaded 0, added 82\n.../p | Progress: resolved 306, reused 306, downloaded 0, added 306, done\nDone in 3.4s\n";
    let (body, ..) = super::build_noise(pnpm).unwrap();
    assert_eq!(body.matches("Progress:").count(), 1, "{body}");
    assert!(body.contains("added 306, done") && body.contains("+306") && body.contains("Done in 3.4s"));
}

#[test]
fn phpunit_rspec_composer_keep_every_failure() {
    let php = "PHPUnit 12.5.4 by Sebastian Bergmann and contributors.\n\n...............................................................  63 / 130 ( 48%)\n\
               .....F.........................................................  126 / 130 ( 96%)\n....  130 / 130 (100%)\n\n\
               There was 1 failure:\n\n1) A\\BTest::testX\nFailed asserting that 2 is identical to 3.\n\n/app/src/BTest.php:12\n\n\
               FAILURES!\nTests: 130, Assertions: 200, Failures: 1.\n";
    let body = run_tests(php);
    assert!(
        !body.contains("63 / 130")
            && body.contains(".....F...")
            && body.contains("BTest.php:12")
            && body.contains("Tests: 130"),
        "{body}"
    );
    let mut doc = String::from("\nFactoryBot\n");
    for i in 0..12 {
        doc.push_str(&format!("  sequence {i}\n    works with integers\n    works with dates\n"));
    }
    doc.push_str("  set_sequence\n    collides (FAILED - 1)\n    later (PENDING: not yet)\n\nFailures:\n\n  1) FactoryBot collides\n     \
                  expected: 2\n          got: 3\n     # ./spec/a_spec.rb:9\n\nFinished in 1.2 seconds\n38 examples, 1 failure, 1 pending\n\n\
                  Failed examples:\n\nrspec ./spec/a_spec.rb:9 # FactoryBot collides\n");
    let body = run_tests(&doc);
    assert!(
        !body.contains("works with integers")
            && body.contains("collides (FAILED - 1)")
            && body.contains("later (PENDING"),
        "{body}"
    );
    assert!(
        body.contains("expected: 2") && body.contains("a_spec.rb:9") && body.contains("38 examples, 1 failure"),
        "{body}"
    );
    let comp = "  - Downloading league/uri (7.5.1)\n  - Downloading psr/log (3.0.2)\n  - Installing league/uri (7.5.1): Extracting archive\n\
                \x20 - Installing psr/log (3.0.2): Extracting archive\n  - Downloading x/y (1.0)\nGenerating autoload files\n";
    let (body, ..) = super::build_noise(comp).unwrap();
    assert!(
        !body.contains("Downloading league/uri")
            && body.contains("Installing psr/log (3.0.2)")
            && body.contains("Downloading x/y (1.0)"),
        "{body}"
    );
}

#[test]
fn a11y_keeps_named_nodes_refs_urls_and_rows() {
    let mut t = String::from("### Snapshot\n```yaml\n- table [ref=e1]:\n  - rowgroup [ref=e2]:\n");
    for i in 0..12 {
        t.push_str(&format!("    - row [ref=r{i}]:\n      - cell [ref=c{i}]:\n        - generic [ref=g{i}]:\n          - link \"Story {i}\" [ref=l{i}] [cursor=pointer]:\n            - /url: item?id={i}\n          - text: \"|\"\n          - generic [ref=k{i}] [cursor=pointer]: hide\n"));
    }
    t.push_str("```\n");
    assert_eq!(super::kind(&t), Some("a11y"));
    let (body, _) = super::a11y(&t).unwrap();
    for keep in [
        "- table [ref=e1]:",
        "  - row [ref=r3]:",
        "    - link \"Story 3\" [ref=l3]:",
        "      - /url: item?id=3",
        "[ref=k3] [cursor=pointer]: hide",
    ] {
        assert!(body.contains(keep), "{keep} missing:\n{body}");
    }
    assert!(
        !body.contains("rowgroup")
            && !body.contains("cell [ref")
            && !body.contains("[ref=g3]")
            && !body.contains("text: \"|\""),
        "{body}"
    );
}

#[test]
fn psql_tables_lose_only_padding() {
    let text = " id |   name    | price 
----+-----------+-------
  1 | Balls     |  0.99
  2 | Fast As a |  1.99
(2 rows)

";
    assert_eq!(super::kind(text), Some("psql"));
    let (body, _) = super::psql(text).unwrap();
    assert_eq!(
        body,
        "id | name | price
---
1 | Balls | 0.99
2 | Fast As a | 1.99
(2 rows)

"
    );
}

#[test]
fn path_lists_group_by_folder_losslessly() {
    let mut v: Vec<String> = (0..12).map(|i| format!("/work/click/src/click/m{i}.py")).collect();
    v.extend((0..10).map(|i| format!("/work/click/tests/test_{i}.py")));
    let text = v.join(
        "
",
    );
    assert_eq!(super::kind(&text), Some("paths"));
    let (body, _) = super::paths(&text).unwrap();
    assert!(
        body.starts_with(
            "/work/click/  (every path below starts here)
src/click/
  m0.py"
        ),
        "{body}"
    );
    assert!(
        body.contains(
            "tests/
  test_0.py"
        ) && body.matches("  m").count() == 12,
        "{body}"
    );
    assert_eq!(
        super::paths(
            "not
a
path list"
        ),
        None
    );
}

#[test]
fn go_repeats_within_a_failing_test_are_counted() {
    let rep = "    a_test.go:65: flag \"bytes\" does not exist\n";
    let text = format!("--- FAIL: TestA (0.00s)\n{rep}    a_test.go:68: expected \"01\"\n{rep}    a_test.go:68: expected \"0101\"\n{rep}\
                        --- FAIL: TestB (0.00s)\n    b_test.go:3: other\n--- FAIL: TestC (0.00s)\n    c_test.go:9: x\nFAIL\nFAIL\tpkg\t0.1s\n");
    let (body, _) = tests(&text).unwrap();
    assert_eq!(body.matches("does not exist").count(), 1, "{body}");
    assert!(
        body.contains("[same line 3 times in this test]")
            && body.contains("expected \"01\"")
            && body.contains("expected \"0101\""),
        "{body}"
    );
}

#[test]
fn msbuild_summary_repeats_are_removed_once_shown() {
    let w = r"C:\p\A.cs(7,24): error CS0029: Cannot implicitly convert type 'int' to 'string' [C:\p\A.csproj]";
    let v = r"C:\p\A.cs(15,34): warning CS8602: Dereference of a possibly null reference. [C:\p\A.csproj]";
    let text = format!("  Determining projects to restore...\n{v}\n{w}\n\nBuild FAILED.\n\n{v}\n{w}\n    1 Warning(s)\n    1 Error(s)\n\nTime Elapsed 00:00:01.20\n");
    assert_eq!(super::kind(&text), Some("msbuild"));
    let (body, _) = super::msbuild(&text).unwrap();
    assert_eq!(body.matches("CS0029").count(), 1);
    assert_eq!(body.matches("CS8602").count(), 1);
    assert!(body.contains("    1 Warning(s)") && body.contains("    1 Error(s)") && body.contains("Build FAILED."));
}

fn shortened(text: &str) -> (String, String) {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::store::Store::new(dir.path()).unwrap();
    let out = crate::pipeline::process(text, &store, &crate::pipeline::Settings::default(), None).unwrap();
    (out.text, out.method)
}

fn passes_audit(text: &str, view: &str, method: &str) {
    let lines = crate::audit::answer_lines(text, view, method);
    assert!(lines.is_none_or(|l| l.missing.is_empty()), "{view}");
    let handle = crate::store::Store::handle(text);
    assert_eq!(crate::audit::contract::check(text, view, method, &handle).failure, None, "{view}");
}

#[test]
fn a_folder_listing_with_a_heading_and_messages_is_grouped_exactly() {
    let top = "/workspace/shop__orders__2.1";
    let mut v = vec![format!("Here are the files up to 2 levels deep in {top}:"), format!("{top}/")];
    v.extend(["LICENSE", "README.md", "docs/"].map(|f| format!("{top}/{f}")));
    v.extend((0..14).map(|i| format!("{top}/docs/guide {i}.rst")));
    v.extend((0..14).map(|i| format!("{top}/app/(shop)/[id]/page{i}.tsx")));
    v.extend(["".into(), "find: '/workspace/private': Permission denied".into(), "[exit code 1]".to_string()]);
    let text = v.join("\n") + "\n";
    let (view, method) = shortened(&text);
    assert_eq!(method, "command(paths)", "{view}");
    assert!(view.contains("level 1, lossless: 32 paths grouped by folder under one shared root"), "{view}");
    assert!(view.contains(&format!("\n{top}/  (every path below starts here)\nHere are the files")), "{view}");
    assert!(view.contains("\n./\n  .\n  LICENSE\n  README.md\n  docs/\ndocs/\n  guide 0.rst\n"), "{view}");
    assert!(view.contains("\napp/(shop)/[id]/\n  page0.tsx\n"), "{view}");
    assert!(view.contains("\n\nfind: '/workspace/private': Permission denied\n[exit code 1]\n"), "{view}");
    passes_audit(&text, &view, &method);
}

#[test]
fn a_path_list_that_would_not_come_back_exactly_stays_whole() {
    let list: Vec<String> = (0..30).map(|i| format!("src/features/orders/part{i}.ts")).collect();
    let with = |line: &str| format!("{line}\n{}", list.join("\n"));
    assert!(super::paths(&with("two lists:")).is_some());
    assert!(super::paths(&with("  an indented heading")).is_none());
    assert!(super::paths(&with("these are under src: /")).is_none());
    let chatty: String = list.iter().map(|p| format!("{p}\nchecked, nothing to do\n")).collect();
    assert!(super::paths(&chatty).is_none());
}

#[test]
fn a_windows_path_list_keeps_folders_with_spaces() {
    let v: Vec<String> = (0..30).map(|i| format!("C:\\Users\\Ann Lee\\shop app\\src\\m{}\\f{i}.rs", i / 10)).collect();
    let (view, method) = shortened(&v.join("\n"));
    assert!(
        view.contains("C:\\Users\\Ann Lee\\shop app\\src\\  (every path below starts here)\nm0\\\n  f0.rs"),
        "{view}"
    );
    passes_audit(&v.join("\n"), &view, &method);
}

fn pytest_run(pass: usize) -> String {
    let rule = |t: &str| format!("{} {t} {}", "=".repeat(190), "=".repeat(190));
    let mut v = vec![rule("test session starts")];
    v.push("platform linux -- Python 3.12.4, pytest-8.3.3, pluggy-1.5.0 -- /opt/venv/bin/python".into());
    v.push("cachedir: .pytest_cache".into());
    v.push("Using --randomly-seed=2602624319".into());
    v.push(
        "hypothesis profile 'default' -> database=DirectoryBasedExampleDatabase(PosixPath('/w/app/.hypothesis'))"
            .into(),
    );
    v.push("benchmark: 5.1.0 (defaults: timer=time.perf_counter disable_gc=False min_rounds=5 warmup=False)".into());
    v.push("rootdir: /w/app".into());
    v.push("configfile: pyproject.toml".into());
    v.push(
        "plugins: cov-6.0.0, randomly-3.16.0, hypothesis-6.119.3, asyncio-0.24.0, xdist-3.6.1, mock-3.14.0, bdd-8.0.0"
            .into(),
    );
    v.push("asyncio: mode=Mode.STRICT, default_loop_scope=None".into());
    v.push(format!("collected {} items", pass + 1));
    v.push(String::new());
    v.extend((0..pass).map(|i| format!("tests/test_a.py::test_{i} PASSED{}[ {}%]", " ".repeat(300), 10 + i)));
    v.push(format!("tests/test_a.py::test_total FAILED{}[100%]", " ".repeat(300)));
    v.push(rule("FAILURES"));
    v.push("plugins: this line was printed by the test itself".into());
    v.extend((0..12).map(|i| format!("order {i} of customer c{i}: {} euros, shipped to street {i}", i * 7)));
    v.push("E   assert 3 == 4".into());
    v.push("tests/test_a.py:12: AssertionError".into());
    v.push(rule(&format!("1 failed, {pass} passed in 0.31s")));
    v.join("\n") + "\n"
}

#[test]
fn a_single_short_start_up_line_is_not_worth_a_sentence() {
    let text: Vec<String> = pytest_run(9)
        .lines()
        .filter(|l| !["hypothesis p", "benchmark: 5", "plugins: cov", "asyncio: mod"].iter().any(|p| l.starts_with(p)))
        .map(str::to_string)
        .collect();
    let (view, _) = shortened(&text.join("\n"));
    assert!(view.contains("\ncachedir: .pytest_cache\n") && !view.contains("start-up lines"), "{view}");
}

#[test]
fn a_short_pytest_run_loses_its_padding_and_plugin_lines_only() {
    for pass in [0, 2] {
        let text = pytest_run(pass);
        let (view, method) = shortened(&text);
        assert_eq!(method, "command(tests)", "{view}");
        for gone in ["cachedir:", "plugins: cov", "hypothesis profile", "benchmark: 5", "asyncio: mode", "    "] {
            assert!(!view.contains(gone), "{gone}: {view}");
        }
        for kept in [
            "platform linux -- Python 3.12.4",
            "Using --randomly-seed=2602624319",
            "rootdir: /w/app",
            "configfile: pyproject.toml",
            "tests/test_a.py::test_total FAILED  [100%]",
            "plugins: this line was printed by the test itself",
            "tests/test_a.py:12: AssertionError",
        ] {
            assert!(view.contains(kept), "{kept}: {view}");
        }
        assert!(view.contains(&format!("========== 1 failed, {pass} passed in 0.31s ==========")), "{view}");
        assert!(view.contains("5 start-up lines on plugins, their settings and the cache left out"), "{view}");
        passes_audit(&text, &view, &method);
        let lost = view.replace("tests/test_a.py::test_total FAILED  [100%]\n", "");
        assert!(!crate::audit::answer_lines(&text, &lost, &method).unwrap().missing.is_empty());
    }
}
