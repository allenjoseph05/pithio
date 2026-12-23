use super::digits_re;
use crate::formats::text;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

re!(msbuild_end_re, r"^Build (succeeded|FAILED)\.$");

re!(msbuild_diag_re, r": (warning|error)( [A-Z]+[0-9]+)? ?: ");

re!(
    msbuild_routine_re,
    r"^\s+(Determining projects to restore\.\.\.|All projects are up-to-date for restore\.|Restored \S.* \(in [0-9.]+ (ms|sec)\)\.|[A-Za-z0-9_.-]+ -> \S.*\.(dll|exe|nupkg|pdb))$"
);

re!(gradle_task_re, r"^> Task :\S+( (UP-TO-DATE|NO-SOURCE|SKIPPED|FROM-CACHE))?$");

re!(gradle_end_re, r"^BUILD (SUCCESSFUL|FAILED) in ");

/// Remove the lines of tasks that did not fail, the first-run welcome banner and the generic "* Try:" hints; every
/// failure, "What went wrong" and the build summary stay.
pub fn gradle(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    if !lines.iter().any(|l| gradle_end_re().is_match(l)) {
        return None;
    }
    let (mut out, mut tasks, mut banner, mut hints) = (Vec::new(), 0usize, false, 0usize);
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if l.starts_with("Welcome to Gradle ") {
            if let Some(k) = lines[i..].iter().position(|x| x.starts_with("For more details see ")) {
                banner = true;
                i += k + 1;
                continue;
            }
        }
        if l == "* Try:" {
            let mut j = i + 1;
            while j < lines.len() && lines[j].starts_with("> ") {
                j += 1;
            }
            hints += j - i - 1;
            i = j;
            continue;
        }
        if gradle_task_re().is_match(l) {
            tasks += 1;
        } else {
            out.push(l);
        }
        i += 1;
    }
    if tasks + hints == 0 && !banner {
        return None;
    }
    let mut parts = vec![format!("{} of tasks that did not fail", text::count(tasks, "'> Task' line"))];
    if banner {
        parts.push("the welcome banner".into());
    }
    if hints > 0 {
        parts.push(text::count(hints, "generic '* Try:' hint"));
    }
    let note = format!("{} removed; failures, 'What went wrong' and the build summary kept in full", parts.join(", "));
    Some((out.join("\n"), note))
}

re!(bk_done_re, r"^#([0-9]+) (DONE|CACHED)\b");

re!(bk_out_re, r"^#([0-9]+) [0-9]+\.[0-9]+ ");

re!(bk_layer_re, r"^#([0-9]+) (sha256:[0-9a-f]{64} \S+ / \S+ [0-9.]+s|extracting sha256:[0-9a-f]{64})$");

re!(bk_keep_re, r"(?i)warn|error|fail|deprecat|denied|not found|vulnerab");

/// Steps that finished (DONE / CACHED): their layer-download progress and the routine output of their commands are
/// removed, except lines mentioning warnings, errors, failures or deprecations. Failed steps, the error box and the
/// Dockerfile excerpt stay untouched.
pub fn docker_build(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let done: HashSet<&str> =
        lines.iter().filter_map(|l| bk_done_re().captures(l).map(|c| c.get(1).unwrap().as_str())).collect();
    let (mut out, mut layer, mut quiet) = (Vec::new(), 0usize, 0usize);
    for &l in &lines {
        if let Some(c) = bk_layer_re().captures(l) {
            if done.contains(c.get(1).unwrap().as_str()) {
                layer += 1;
                continue;
            }
        }
        if let Some(c) = bk_out_re().captures(l) {
            if done.contains(c.get(1).unwrap().as_str()) && !bk_keep_re().is_match(l) {
                quiet += 1;
                continue;
            }
        }
        out.push(l);
    }
    if layer + quiet == 0 {
        return None;
    }
    let removed: Vec<String> = [(quiet, "routine output line"), (layer, "layer-progress line")]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, noun)| text::count(*n, noun))
        .collect();
    let removed = removed.join(" and ");
    let note = format!("steps that finished: {removed} removed (lines mentioning warnings, errors or deprecations kept); failed steps and the error report kept in full");
    Some((out.join("\n"), note))
}

re!(frame_any_re, r"^\s+at \S");

re!(
    plumbing_re,
    r"^\s+at (java\.base/(jdk\.internal\.reflect\.|java\.lang\.reflect\.Method\.invoke|java\.util\.(ArrayList\.forEach|stream\.|Spliterators?\.|Iterator\.forEachRemaining|concurrent\.)|java\.lang\.Thread\.run)|(org\.junit\.platform|org\.junit\.jupiter\.engine|org\.apache\.maven\.surefire|org\.gradle\.api\.internal\.tasks\.testing|org\.gradle\.internal\.(dispatch|remote|concurrent|actor)|worker\.org\.gradle)\.|jdk\.internal\.reflect\.|sun\.reflect\.|System\.Reflection\.(MethodBaseInvoker|RuntimeMethodInfo)|System\.RuntimeMethodHandle\.|Xunit\.(Sdk|v3)\.)"
);

re!(mtp_from_re, r"^  from \S.*\.dll \(");

/// Remove test-runner plumbing frames (the first frame of each trace and every other frame stay; each removed run
/// becomes one "... N frames omitted" line), and for dotnet test the second copy of each failure message and repeats
/// of an identical "from <dll>" line. None when there is nothing to remove.
pub fn runner_noise(text: &str) -> Option<(String, String, Vec<usize>)> {
    if !text.contains("\tat ") && !text.contains("   at ") && !text.contains("  from ") {
        return None;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut out, mut frames, mut dup, mut froms): (Vec<String>, usize, usize, usize) = (Vec::new(), 0, 0, 0);
    let mut seen_from: HashSet<&str> = HashSet::new();
    let mut from: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if mtp_from_re().is_match(l) {
            let start = out.iter().rposition(|x| x.starts_with("failed ")).unwrap_or(out.len().saturating_sub(8));
            let above: HashSet<String> = out[start..].iter().map(|x| x.trim().to_string()).collect();
            if seen_from.insert(l) {
                out.push(l.to_string());
                from.push(i + 1);
            } else {
                froms += 1;
            }
            i += 1;
            while i < lines.len()
                && !frame_any_re().is_match(lines[i])
                && !lines[i].trim().is_empty()
                && above.contains(lines[i].trim())
            {
                dup += 1;
                i += 1;
            }
            continue;
        }
        if plumbing_re().is_match(l) && i > 0 && frame_any_re().is_match(lines[i - 1]) {
            let mut j = i;
            while j < lines.len() && plumbing_re().is_match(lines[j]) {
                j += 1;
            }
            let n = j - i;
            let indent: String = l.chars().take_while(|c| c.is_whitespace()).collect();
            out.push(format!("{indent}... {n} test-runner frame{} omitted (pithio)", if n == 1 { "" } else { "s" }));
            from.push(0);
            frames += n;
            i = j;
            continue;
        }
        out.push(l.to_string());
        from.push(i + 1);
        i += 1;
    }
    if frames + dup + froms == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if frames > 0 {
        parts.push(format!("{} of the test runner's own machinery (JUnit / Surefire / Gradle / reflection) omitted, the first frame of every trace and all project frames kept", text::count(frames, "stack frame")));
    }
    if dup + froms > 0 {
        let removed: Vec<String> = [(dup, "repeated failure-message line"), (froms, "repeated 'from <dll>' line")]
            .iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, noun)| text::count(*n, noun))
            .collect();
        parts.push(format!("{} removed", removed.join(" and ")));
    }
    Some((out.join("\n"), parts.join("; "), from))
}

re!(
    mvn_noise_re,
    r"^\[INFO\] ?(\s*|[-=]{20,}|--- .+ ---|Scanning for projects\.\.\.|Copying [0-9]+ resources?.*|Nothing to compile.*|Recompiling the module.*|Changes detected - recompiling the module!.*|Compiling [0-9]+ source files?.*|skip non existing resourceDirectory.*|Using auto detected provider.*|Using '[^']+' encoding.*|No sources to compile|Building jar: .*|Tests are skipped\.|Not copying test resources|Not compiling test sources)$"
);

re!(snapshot_re, r"(?i)\bprogress: (resolved|downloaded|reused|added) [0-9]");

re!(composer_download_re, r"^\s+- Downloading (\S+) \((\S+)\)$");

re!(composer_install_re, r"^\s+- Installing (\S+) \((\S+)\)");

/// Lines that only report progress of a build step that went on: Maven's standard `[INFO]` messages (separators,
/// plugin banners, "Compiling N source files", ...; every [ERROR], [WARNING], test and build result stays) and
/// progress snapshots superseded by a later one of the same kind (pnpm "Progress: resolved N, reused N, ..."; the last
/// stays). None when there is nothing to remove.
pub fn build_noise(text: &str) -> Option<(String, String, Vec<usize>)> {
    let maven = text.contains("[INFO] ") && text.split('\n').filter(|l| l.starts_with("[INFO]")).take(5).count() == 5;
    let snap = text.contains("rogress: ");
    let composer = text.contains("- Downloading ") && text.contains("- Installing ");
    if !maven && !snap && !composer {
        return None;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let installed: HashSet<(String, String)> = if composer {
        lines
            .iter()
            .filter_map(|l| composer_install_re().captures(l))
            .map(|c| (c[1].to_string(), c[2].to_string()))
            .collect()
    } else {
        HashSet::new()
    };
    let key = |l: &str| digits_re().replace_all(l, "#").into_owned();
    let mut last: HashMap<String, usize> = HashMap::new();
    if snap {
        for (i, l) in lines.iter().enumerate() {
            if snapshot_re().is_match(l) {
                let k = key(l.trim_end_matches(", done"));
                last.insert(k, i);
            }
        }
    }
    let (mut out, mut info, mut snaps, mut downloads) = (Vec::new(), 0usize, 0usize, 0usize);
    let mut from: Vec<usize> = Vec::new();
    for (i, &l) in lines.iter().enumerate() {
        if composer
            && composer_download_re()
                .captures(l)
                .is_some_and(|c| installed.contains(&(c[1].to_string(), c[2].to_string())))
        {
            downloads += 1;
            continue;
        }
        if maven && mvn_noise_re().is_match(l) {
            info += 1;
            continue;
        }
        if snap && snapshot_re().is_match(l) && last.get(&key(l.trim_end_matches(", done"))) != Some(&i) {
            snaps += 1;
            continue;
        }
        out.push(l);
        from.push(i + 1);
    }
    if info + snaps + downloads == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if downloads > 0 {
        parts.push(format!(
            "{} removed (each package's '- Installing' line with the same version kept)",
            text::count(downloads, "composer '- Downloading' line")
        ));
    }
    if info > 0 {
        parts.push(format!("{info} routine Maven [INFO] lines (separators, plugin banners, 'Compiling N source files' and the like) removed; every [ERROR], [WARNING], test and build result kept"));
    }
    if snaps > 0 {
        parts.push(format!("{} removed (the last of each kind kept)", text::count(snaps, "progress snapshot")));
    }
    Some((out.join("\n"), parts.join("; "), from))
}

/// Remove the end summary's second copy of each warning / error (the line is kept where it first appeared). Nothing
/// else changes: counts ("2 Warning(s)"), timings and every first occurrence stay.
pub fn msbuild(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let end = lines.iter().rposition(|l| msbuild_end_re().is_match(l))?;
    let before: HashSet<&str> = lines[..end].iter().copied().filter(|l| msbuild_diag_re().is_match(l)).collect();
    let routine = |l: &str| msbuild_routine_re().is_match(l);
    let mut out: Vec<&str> = lines[..=end].iter().copied().filter(|l| !routine(l)).collect();
    let progress = end + 1 - out.len();
    let mut removed = 0usize;
    for &l in &lines[end + 1..] {
        if msbuild_diag_re().is_match(l) && before.contains(l) {
            removed += 1;
        } else {
            out.push(l);
        }
    }
    if removed + progress == 0 {
        return None;
    }
    let mut note = format!("{removed} warnings / errors repeated in MSBuild's end summary removed (each is shown once, where it was first reported); counts kept");
    if progress > 0 {
        note.push_str(&format!(
            "; {} removed (restore status, 'Project -> output.dll')",
            text::count(progress, "routine line")
        ));
    }
    Some((out.join("\n"), note))
}
