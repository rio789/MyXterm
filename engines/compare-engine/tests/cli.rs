use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let parent = fs::canonicalize(std::env::temp_dir()).unwrap();
        loop {
            let path = parent.join(format!(
                "jettyterm-compare-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("{err}"),
            }
        }
    }

    fn write(&self, path: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path
    }

    fn run(&self, options: &[&str], left: &Path, right: &Path) -> Output {
        self.command()
            .args(options)
            .arg(left)
            .arg(right)
            .output()
            .unwrap()
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jettyterm-compare-engine"));
        command.current_dir(&self.0);
        command
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn code(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn text_matches_the_desktop_fixture_and_leaves_inputs_unchanged() {
    let s = Sandbox::new();
    let left_bytes = b"\xef\xbb\xbfhead\r\nold\rkeep\nlast";
    let right_bytes = b"head\nnew\nextra\nkeep\nlast\n";
    let left = s.write("-left.txt", left_bytes);
    let right = s.write("right.txt", right_bytes);
    let output = s.run(&["text", "--"], Path::new("-left.txt"), &right);
    code(&output, 1);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "block\t2\t3\nrow\t2\t\"old\\n\"\t2\t\"new\\n\"\nrow\t-\t-\t3\t\"extra\\n\"\nblock\t5\t5\nrow\t4\t\"last\"\t5\t\"last\\n\"\n"
    );
    assert_eq!(fs::read(left).unwrap(), left_bytes);
    assert_eq!(fs::read(right).unwrap(), right_bytes);
}

#[test]
fn text_normalizes_line_endings_and_validates_limits() {
    let s = Sandbox::new();
    let left = s.write("left", b"\xef\xbb\xbfalpha\r\nbeta\r");
    let right = s.write("right", b"alpha\nbeta\n");
    let output = s.run(&["text"], &left, &right);
    code(&output, 0);
    assert_eq!(output.stdout, b"equal\n");
    for (bytes, expected) in [
        (vec![0xff, 0xfe], "unsupported text encoding"),
        (b"binary\0".to_vec(), "binary file"),
        (vec![b'a'; 2 * 1024 * 1024 + 1], "byte limit"),
        (vec![b'\n'; 50_001], "line limit"),
    ] {
        fs::write(&left, bytes).unwrap();
        let output = s.run(&["text"], &left, &right);
        code(&output, 2);
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn directory_compares_bytes_and_types_with_shared_globs() {
    let s = Sandbox::new();
    s.write("left/changed", b"\0");
    s.write("right/changed", b"\x01");
    s.write("left/ignored/build.log", b"left");
    s.write("right/ignored/build.log", b"right");
    s.write("left/a/deep/vendor/extra", b"ignored");
    fs::create_dir_all(s.0.join("right/a/deep")).unwrap();
    s.write("left/left-only", b"left");
    s.write("right/right-only", b"right");
    s.write("left/type", b"file");
    fs::create_dir(s.0.join("right/type")).unwrap();
    let left = s.0.join("left");
    let right = s.0.join("right");
    let output = s.run(
        &["directory", "--ignore", "*.log,a/**/vendor"],
        &left,
        &right,
    );
    code(&output, 1);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "content\t\"changed\"\nleft-only\t\"left-only\"\nright-only\t\"right-only\"\ntype\t\"type\"\n"
    );
    let output = s.run(&["directory"], &left, &left);
    code(&output, 0);
    assert_eq!(output.stdout, b"equal\n");
    assert_eq!(fs::read(left.join("changed")).unwrap(), b"\0");
    assert_eq!(fs::read(right.join("changed")).unwrap(), b"\x01");
}

#[test]
fn directory_reports_incomplete_and_rejects_invalid_arguments() {
    let s = Sandbox::new();
    for side in ["left", "right"] {
        let file = s.write(&format!("{side}/large"), b"");
        fs::OpenOptions::new()
            .write(true)
            .open(file)
            .unwrap()
            .set_len(16 * 1024 * 1024 + 1)
            .unwrap();
    }
    let left = s.0.join("left");
    let right = s.0.join("right");
    let output = s.run(&["directory"], &left, &right);
    code(&output, 2);
    assert_eq!(output.stdout, b"unverified\t\"large\"\n");
    assert!(String::from_utf8_lossy(&output.stderr).contains("incomplete"));
    for output in [
        s.run(&["directory", "--ignore", "../outside"], &left, &right),
        s.run(&["directory"], &left, &s.0.join("missing")),
        s.run(&["text"], &left, &right),
        s.command().arg("text").output().unwrap(),
        s.command().args(["--version", "--help"]).output().unwrap(),
    ] {
        code(&output, 2);
        assert!(output.stdout.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn directory_records_links_as_entries_without_traversing_them() {
    use std::os::unix::fs::symlink;
    let s = Sandbox::new();
    s.write("outside/secret", b"never traverse");
    fs::create_dir(s.0.join("left")).unwrap();
    fs::create_dir(s.0.join("right")).unwrap();
    symlink("../outside", s.0.join("left/link")).unwrap();
    symlink("../missing", s.0.join("right/link")).unwrap();
    let output = s.run(&["directory"], Path::new("left"), Path::new("right"));
    code(&output, 1);
    assert_eq!(output.stdout, b"content\t\"link\"\n");
    code(
        &s.run(&["directory"], Path::new("left/link/"), Path::new("right")),
        2,
    );
    code(
        &s.run(&["text"], Path::new("left/link"), Path::new("right/link")),
        2,
    );
}
