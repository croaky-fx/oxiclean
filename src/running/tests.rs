use super::*;
use crate::testdir::TestDir;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

/// A shell that says it is up and then waits to be told to go. Once it has
/// said so, `/proc` has its arguments, environment and directory.
fn waiting(command: &mut Command) -> Child {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    child
}

fn shell() -> Command {
    let mut command = Command::new("/bin/sh");
    command.env_clear().args(["-c", "echo up; read line"]);
    command
}

fn refers(child: &Child, dir: &Path) -> bool {
    Process(PathBuf::from(format!("/proc/{}", child.id()))).refers_to(dir)
}

fn end(mut child: Child) {
    drop(child.stdin.take());
    child.wait().unwrap();
}

#[test]
fn test_a_path_ends_where_the_next_one_starts() {
    let dir = b"/c/abc";
    for text in [
        &b"/c/abc"[..],
        b"node\0/c/abc/bin/x\0",
        b"PATH=/c/abc:/usr/bin",
    ] {
        assert!(mentions(text, dir), "{text:?}");
    }
    for text in [&b"/c/abcd/bin"[..], b"/c/ab", b""] {
        assert!(!mentions(text, dir), "{text:?}");
    }
}

#[test]
fn test_a_process_refers_to_a_directory_it_uses() {
    let tmp = TestDir::new("running_refers");
    let (used, other) = (tmp.join("used"), tmp.join("used-not"));
    fs::create_dir_all(&used).unwrap();
    fs::create_dir_all(&other).unwrap();

    let in_it = waiting(shell().current_dir(&used));
    let in_argument = waiting(shell().arg(used.join("bin/server")));
    let in_variable = waiting(shell().env("PATH", used.join(".bin")));
    let mut holder = Command::new("/bin/sh");
    holder
        .env_clear()
        .args(["-c", "exec 3<\"$HELD\"; unset HELD; echo up; read line"]);
    fs::write(used.join("held"), b"x").unwrap();
    // The variable is still in `environ` after `unset`, so the file is named
    // through a link outside the directory: only the open descriptor tells.
    std::os::unix::fs::symlink(used.join("held"), tmp.join("link")).unwrap();
    let has_open = waiting(holder.env("HELD", tmp.join("link")));

    for child in [in_it, in_argument, in_variable, has_open] {
        assert!(refers(&child, &used));
        assert!(!refers(&child, &other));
        end(child);
    }
}

#[test]
fn test_a_program_is_known_by_its_name() {
    let child = waiting(&mut shell());
    let process = Process(PathBuf::from(format!("/proc/{}", child.id())));
    assert!(process.is_program("sh", None));
    assert!(!process.is_program("rustup", None));
    assert!(process.is_program("rustup", Some(Path::new("/bin/sh"))));
    end(child);
}

#[test]
fn test_every_kind_of_lock_in_the_table_is_read() {
    let table = "\
1: POSIX  ADVISORY  WRITE 724 00:1a:1201 0 EOF
2: FLOCK  ADVISORY  WRITE 911 103:06:88 0 EOF
2: -> FLOCK  ADVISORY  WRITE 912 103:06:89 0 EOF
3: OFDLCK ADVISORY  READ  -1 08:02:5250001 0 EOF
";
    let mut found: Vec<u64> = locked_inodes(table).into_iter().collect();
    found.sort_unstable();
    assert_eq!(found, [88, 89, 1201, 5250001]);
    assert!(locked_inodes("").is_empty());
}

#[test]
fn test_what_is_inside_a_directory_counts_as_the_directory_in_use() {
    let used = InUse::of(&[Path::new("/c/abc/x"), Path::new("/c/file")], &[]);
    for held in ["/c/abc", "/c/abc/x", "/c/file", "/c"] {
        assert!(used.holds(Path::new(held)), "{held}");
    }
    for free in ["/c/ab", "/c/abcd", "/c/abc/x/y", "/d"] {
        assert!(!used.holds(Path::new(free)), "{free}");
    }
}

#[test]
fn test_a_name_is_the_whole_of_a_program_name_or_its_start() {
    let used = InUse::of(&[], &["thorium-browser", "opera", "kded6"]);
    for name in ["thorium", "Thorium", "thorium-browser", "opera"] {
        assert!(used.runs(name), "{name}");
    }
    for name in ["thor", "operate", "kde", "browser", ""] {
        assert!(!used.runs(name), "{name}");
    }
}

#[test]
fn test_the_files_of_a_maps_table_are_read() {
    let table = b"\
55d0-55d1 r-xp 00000000 103:06 88 /usr/bin/cat
7f10-7f11 rw-s 00000000 103:06 89 /home/a b/.cache/index (deleted)
7ffd-7ffe rw-p 00000000 00:00 0 [stack]
7ffe-7fff rw-p 00000000 00:00 0
";
    let found: Vec<PathBuf> = mapped_files(table).collect();
    assert_eq!(
        found,
        [
            PathBuf::from("/usr/bin/cat"),
            PathBuf::from("/home/a b/.cache/index (deleted)"),
        ]
    );
}

#[test]
fn test_a_file_held_by_a_program_of_the_user_is_in_use() {
    let tmp = TestDir::new("running_in_use");
    let held = tmp.join("entry/held");
    fs::create_dir_all(tmp.join("entry")).unwrap();
    fs::write(&held, b"x").unwrap();
    let mut command = Command::new("/bin/sh");
    command
        .env_clear()
        .current_dir("/")
        .args(["-c", "exec 3<\"$1\"; echo up; read line", "sh"])
        .arg(&held);
    let child = waiting(&mut command);

    let owner = fs::metadata(&*tmp).unwrap().uid();
    assert!(InUse::read(owner).unwrap().holds(&tmp.join("entry")));
    assert!(!InUse::read(owner.wrapping_add(1))
        .unwrap()
        .holds(&tmp.join("entry")));
    end(child);
}

#[test]
fn test_a_sandbox_names_its_application() {
    let info = "[Application]\nname=org.vinegarhq.Sober\nruntime=runtime/x/y/z\n";
    assert_eq!(flatpak_app(info), Some("org.vinegarhq.Sober"));
    assert_eq!(flatpak_app("[Instance]\ninstance-id=1\n"), None);
    let used = InUse::of(&[], &[]).with_flatpak("org.vinegarhq.Sober");
    assert!(used.runs_flatpak("org.vinegarhq.Sober"));
    assert!(!used.runs_flatpak("org.vinegarhq"));
}

#[test]
fn test_a_container_with_a_folder_from_outside_is_said() {
    let dir = TestDir::new("container");
    let home = PathBuf::from("/home/someone");
    let dirs = [home.clone(), home.join(".cache")];
    let shared = Mounts::of(&[Path::new("/"), &home]);
    let own = Mounts::of(&[Path::new("/"), Path::new("/proc")]);
    let hidden = |mounts: &Mounts| hidden_by_container(&dir, mounts, &dirs);
    let map = dir.join("proc/self/uid_map");
    fs::create_dir_all(map.parent().unwrap()).unwrap();

    // The first namespace: nothing is hidden, whatever is mounted.
    fs::write(&map, "         0          0 4294967295\n").unwrap();
    assert!(!hidden(&shared));

    // A user namespace, as a rootless container has.
    fs::write(&map, "         0       1000          1\n").unwrap();
    assert!(hidden(&shared));
    assert!(!hidden(&own), "a home of its own is not shared");
    let above = Mounts::of(&[Path::new("/home")]);
    assert!(hidden(&above), "a mount above the home");
    let cache = Mounts::of(&[&home.join(".cache")]);
    assert!(hidden(&cache), "only the cache is from outside");

    // Docker's own mark, with the ids of the first namespace.
    fs::write(&map, "0 0 4294967295\n").unwrap();
    fs::write(dir.join(".dockerenv"), "").unwrap();
    assert!(hidden(&shared));
    assert!(!hidden(&own));
}
