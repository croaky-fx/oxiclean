use super::*;

// ── AUR helper table ──

#[test]
fn test_trizen_clean_is_aur_scoped() {
    // Regression guard for a real overreach: without `-a`, trizen's clean
    // also runs `pacman -Scc` on the shared pacman cache, wiping every
    // cached package including installed ones. That is --deep behaviour,
    // so a plain run must never trigger it. Both flag sets stay scoped.
    let trizen = AUR_HELPERS.iter().find(|h| h.bin == "trizen").unwrap();
    assert!(trizen.clean.unwrap().contains(&"-Sca"));
    assert!(trizen.deep_clean.unwrap().contains(&"-Scca"));
}

#[test]
fn test_aura_never_uses_a_clean_command() {
    // aura has no command that cleans aura's own cache: `-Sc` passes
    // through to pacman, and `-Cc` needs a mandatory count and also targets
    // the pacman cache. Either would duplicate pkg_cache's `pacman -Sc`
    // while leaving aura's cache untouched, so aura must stay on the
    // prune-by-directory path.
    let aura = AUR_HELPERS.iter().find(|h| h.bin == "aura").unwrap();
    assert!(aura.clean.is_none());
    assert!(aura.deep_clean.is_none());
    assert!(!aura.prune_dirs.is_empty());
}

#[test]
fn test_pruned_dirs_never_include_user_state() {
    // `snapshots/` holds user-saved package restore points that aura's `-B`
    // restores from, and `hashes/` is build bookkeeping — both are state, not
    // cache. Nothing we prune may name either, in the safe or the deep list.
    for h in AUR_HELPERS {
        for dir in h.prune_dirs.iter().chain(h.prune_dirs_deep.iter()) {
            assert_ne!(*dir, "snapshots", "{} would delete restore points", h.bin);
            assert_ne!(*dir, "hashes", "{} would delete build bookkeeping", h.bin);
            assert!(
                !dir.is_empty() && !dir.contains('/') && !dir.contains(".."),
                "{} has a prune dir that is not a plain child name: {:?}",
                h.bin,
                dir
            );
        }
    }
}

#[test]
fn test_hand_pruned_helpers_never_share_a_dir_between_modes() {
    // A dir listed in both lists would be cleared twice in a --deep run.
    for h in AUR_HELPERS {
        for d in h.prune_dirs_deep {
            assert!(
                !h.prune_dirs.contains(d),
                "{} lists {:?} in both prune lists",
                h.bin,
                d
            );
        }
    }
}

#[test]
fn test_every_helper_is_cleanable_exactly_one_way() {
    // A helper must either drive its own clean command or be pruned by
    // directory — never both (double work) and never neither (silently
    // reports "already clean" forever).
    for h in AUR_HELPERS {
        let by_command = h.clean.is_some();
        let by_prune = !h.prune_dirs.is_empty();
        assert!(
            by_command != by_prune,
            "{} must be cleaned by exactly one mechanism",
            h.bin
        );
        // Deep flags only make sense alongside a safe counterpart.
        if h.clean.is_none() {
            assert!(h.deep_clean.is_none(), "{} has orphaned deep flags", h.bin);
        }
    }
}

#[test]
fn test_command_helpers_are_noninteractive_and_distinct() {
    // A missing --noconfirm would hang a --yes/cron run waiting on stdin,
    // and a helper whose deep flags equal its safe flags would silently
    // apply deep behaviour to every plain run.
    for h in AUR_HELPERS {
        let (Some(clean), Some(deep)) = (h.clean, h.deep_clean) else {
            continue;
        };
        assert!(
            clean.contains(&"--noconfirm"),
            "{} safe clean would block on stdin",
            h.bin
        );
        assert!(
            deep.contains(&"--noconfirm"),
            "{} deep clean would block on stdin",
            h.bin
        );
        assert_ne!(
            clean, deep,
            "{} would apply deep behaviour on a plain run",
            h.bin
        );
    }
}

#[test]
fn test_aur_helpers_returns_only_installed_in_table_order() {
    // aur_helpers() filters the table by which(); the result must stay a
    // subsequence of the table so output order is deterministic and no
    // unknown binary can appear.
    let found = aur_helpers();
    let table: Vec<&str> = AUR_HELPERS.iter().map(|h| h.bin).collect();
    let mut idx = 0usize;
    for h in &found {
        let pos = table[idx..]
            .iter()
            .position(|b| *b == h.bin)
            .unwrap_or_else(|| panic!("{} is out of table order or unknown", h.bin));
        idx += pos + 1;
    }
}

// ── detection logic tests (pure, no I/O) ──

#[test]
fn test_detect_arch_direct() {
    let content = "ID=arch\nPRETTY_NAME=\"Arch Linux\"\n";
    assert_eq!(distro_from_str(content), Distro::Arch);
}

#[test]
fn test_detect_cachyos_via_id() {
    // CachyOS sets ID=cachyos directly (not just ID_LIKE)
    let content = "ID=cachyos\nID_LIKE=arch\n";
    assert_eq!(distro_from_str(content), Distro::Arch);
}

#[test]
fn test_detect_derivative_via_id_like() {
    // Distros not in the direct list should fall back to ID_LIKE
    let content = "ID=linuxmint\nID_LIKE=ubuntu debian\n";
    assert_eq!(distro_from_str(content), Distro::Debian);
}

#[test]
fn test_detect_opensuse_variants() {
    // IDs starting with "opensuse" (not exact match) should still map to Suse
    let content = "ID=opensuse-tumbleweed\n";
    assert_eq!(distro_from_str(content), Distro::Suse);
}

#[test]
fn test_detect_unknown_no_panic() {
    let content = "ID=somethingweird\nID_LIKE=alsounknown\n";
    assert_eq!(distro_from_str(content), Distro::Unknown);
}

#[test]
fn test_detect_empty_os_release() {
    let content = "";
    assert_eq!(distro_from_str(content), Distro::Unknown);
}

#[test]
fn test_detect_single_quoted_id() {
    // Regression guard: Gentoo ships `ID='gentoo'` (single quotes), and the
    // os-release spec explicitly permits either quote style. Trimming only
    // `"` left the single quotes attached and dropped the distro into
    // `Unknown`. This test locks in the fix.
    let content = "ID='gentoo'\nID_LIKE=''\n";
    assert_eq!(distro_from_str(content), Distro::Gentoo);
}

#[test]
fn test_detect_double_quoted_id_still_works() {
    // The original quote style must keep working after the fix.
    let content = "ID=\"gentoo\"\n";
    assert_eq!(distro_from_str(content), Distro::Gentoo);
}

#[test]
fn test_detect_single_quoted_id_like_fallback() {
    // Derivatives that only match through ID_LIKE must also survive single
    // quotes — a hand-edited `ID_LIKE='ubuntu debian'` used to fall through.
    let content = "ID=somenewthing\nID_LIKE='ubuntu debian'\n";
    assert_eq!(distro_from_str(content), Distro::Debian);
}

#[test]
fn test_detect_unquoted_id_still_works() {
    // Unquoted values (the common Arch/Fedora style) must be unaffected —
    // trim_matches is a no-op when the delimiter isn't present.
    let content = "ID=funtoo\n";
    assert_eq!(distro_from_str(content), Distro::Gentoo);
}

#[test]
fn test_every_distribution_is_named_and_has_its_package_manager() {
    for (distro, name, manager) in [
        (Distro::Arch, "Arch Linux", "pacman"),
        (Distro::Debian, "Debian/Ubuntu", "apt"),
        (Distro::Fedora, "Fedora/RHEL", "dnf/yum"),
        (Distro::Suse, "openSUSE/SLES", "zypper"),
        (Distro::Nix, "NixOS", "nix"),
        (Distro::Void, "Void Linux", "xbps"),
        (Distro::Alpine, "Alpine Linux", "apk"),
        (Distro::Gentoo, "Gentoo", "portage"),
        (Distro::Solus, "Solus", "eopkg"),
        (Distro::Clear, "Clear Linux", "swupd"),
        (Distro::Unknown, "Unknown", "N/A"),
    ] {
        assert_eq!(distro.name(), name);
        assert_eq!(distro.pkg_manager(), manager, "{name}");
    }
}

#[test]
fn test_each_id_finds_its_distribution() {
    for (id, distro) in [
        ("arch", Distro::Arch),
        ("cachyos", Distro::Arch),
        ("debian", Distro::Debian),
        ("ubuntu", Distro::Debian),
        ("fedora", Distro::Fedora),
        ("rocky", Distro::Fedora),
        ("sles", Distro::Suse),
        ("suse", Distro::Suse),
        ("opensuse-slowroll", Distro::Suse),
        ("nixos", Distro::Nix),
        ("void", Distro::Void),
        ("alpine", Distro::Alpine),
        ("postmarketos", Distro::Alpine),
        ("gentoo", Distro::Gentoo),
        ("funtoo", Distro::Gentoo),
        ("calculate", Distro::Gentoo),
        ("solus", Distro::Solus),
        ("clear-linux-os", Distro::Clear),
    ] {
        assert_eq!(distro_from_str(&format!("ID={id}\n")), distro, "ID={id}");
    }
}

#[test]
fn test_a_derivative_is_found_through_any_one_of_the_names_it_is_like() {
    for (like, distro) in [
        ("arch", Distro::Arch),
        ("debian", Distro::Debian),
        ("ubuntu", Distro::Debian),
        ("fedora", Distro::Fedora),
        ("rhel", Distro::Fedora),
        ("rhel fedora", Distro::Fedora),
        ("suse", Distro::Suse),
    ] {
        let content = format!("ID=somenewthing\nID_LIKE=\"{like}\"\n");
        assert_eq!(distro_from_str(&content), distro, "ID_LIKE={like}");
    }
}

#[test]
fn test_the_pretty_name_is_read_without_its_quotes() {
    assert_eq!(
        pretty_name_from_str("PRETTY_NAME=\"Arch Linux\"\n"),
        "Arch Linux"
    );
    assert_eq!(
        pretty_name_from_str("ID=gentoo\nPRETTY_NAME='Gentoo Linux'\n"),
        "Gentoo Linux"
    );
    assert_eq!(pretty_name_from_str("PRETTY_NAME=Plain\n"), "Plain");
    assert_eq!(
        pretty_name_from_str("PRETTY_NAME=\"It's Linux\"\n"),
        "It's Linux"
    );
    assert_eq!(
        pretty_name_from_str("NAME=\"Arch Linux\"\n"),
        "Unknown Linux"
    );
    assert_eq!(pretty_name_from_str(""), "Unknown Linux");
}

// ── smoke tests for live detection (no panic) ──

#[test]
fn test_detection_doesnt_panic() {
    let d = distro();
    assert!(!d.name().is_empty());
}

#[test]
fn test_pretty_name_not_empty() {
    assert!(!pretty_name().is_empty());
}

// ── Privilege enum ──

#[test]
fn test_privilege_name() {
    assert_eq!(Privilege::Sudo.name(), "sudo");
    assert_eq!(Privilege::Doas.name(), "doas");
    // Root means "no escalation wrapper" — name() must return an empty string
    // so that callers never accidentally exec a binary called "".
    assert_eq!(Privilege::Root.name(), "");
    // None means "no escalation tool exists" — also an empty name so it is
    // never spawned; callers gate on the variant, not the name.
    assert_eq!(Privilege::None.name(), "");
}

#[test]
fn test_privilege_equality() {
    // Privilege is Copy + PartialEq so call sites can compare cheaply.
    let p = Privilege::Doas;
    assert_eq!(p, Privilege::Doas);
    assert_ne!(p, Privilege::Sudo);
    assert_ne!(p, Privilege::Root);
    assert_ne!(p, Privilege::None);
}

#[test]
fn test_find_privilege_doesnt_panic() {
    // Live detection must always return *some* variant — never panic.
    let _ = find_privilege();
}

// ── DiskType: rotational parsing (pure) ──

#[test]
fn test_disk_type_from_rotational_0() {
    assert_eq!(disk_type_from_rotational("0", "sda"), DiskType::SSD);
}

#[test]
fn test_disk_type_from_rotational_1() {
    assert_eq!(disk_type_from_rotational("1", "sda"), DiskType::HDD);
}

#[test]
fn test_disk_type_rotational_with_trailing_newline() {
    // /sys/block/*/queue/rotational always ends with '\n' — must be trimmed.
    assert_eq!(disk_type_from_rotational("0\n", "sda"), DiskType::SSD);
    assert_eq!(disk_type_from_rotational("1\n", "sda"), DiskType::HDD);
}

#[test]
fn test_disk_type_nvme_by_name() {
    // NVMe is identified by the block-name prefix, regardless of the
    // rotational flag (some buggy NVMe report rotational=1).
    assert_eq!(disk_type_from_rotational("0", "nvme0n1"), DiskType::NVMe);
    assert_eq!(disk_type_from_rotational("1", "nvme0n1"), DiskType::NVMe);
}

#[test]
fn test_disk_type_unknown_on_garbage() {
    assert_eq!(
        disk_type_from_rotational("garbage", "sda"),
        DiskType::Unknown
    );
    assert_eq!(disk_type_from_rotational("", "sda"), DiskType::Unknown);
}

// ── block_name extraction (pure) ──

#[test]
fn test_extract_block_name_sata() {
    assert_eq!(extract_block_name("/dev/sda3"), "sda");
    assert_eq!(extract_block_name("/dev/sdb"), "sdb");
    assert_eq!(extract_block_name("/dev/sda12"), "sda");
}

#[test]
fn test_extract_block_name_nvme() {
    assert_eq!(extract_block_name("/dev/nvme0n1p2"), "nvme0n1");
    assert_eq!(extract_block_name("/dev/nvme0n1"), "nvme0n1");
    assert_eq!(extract_block_name("/dev/nvme1n1p15"), "nvme1n1");
}

#[test]
fn test_extract_block_name_mmcblk() {
    // SD cards, eMMC.
    assert_eq!(extract_block_name("/dev/mmcblk0p1"), "mmcblk0");
    assert_eq!(extract_block_name("/dev/mmcblk0"), "mmcblk0");
}

#[test]
fn test_a_trailing_p_is_not_a_partition() {
    assert_eq!(extract_block_name("/dev/nvme0n1p"), "nvme0n1p");
    assert_eq!(extract_block_name("/dev/mmcblk0p"), "mmcblk0p");
    assert_eq!(extract_block_name("/dev/nvme0n1p2"), "nvme0n1");
}

#[test]
fn test_extract_block_name_empty() {
    // Empty / unparseable input must not panic and must round-trip cleanly.
    assert_eq!(extract_block_name(""), "");
}

// ── find_mount_device_in: pure parsing of /proc/mounts ──

#[test]
fn test_find_mount_device_root() {
    let mounts = "\
proc /proc proc rw,nosuid,nodev,noexec,relatime 0 0
/dev/sda2 / ext4 rw,relatime 0 0
/dev/sda3 /home ext4 rw,relatime 0 0
";
    assert_eq!(
        find_mount_device_in(mounts, "/"),
        Some("/dev/sda2".to_string())
    );
    assert_eq!(
        find_mount_device_in(mounts, "/home"),
        Some("/dev/sda3".to_string())
    );
}

#[test]
fn test_find_mount_device_missing() {
    let mounts = "/dev/sda1 / ext4 rw 0 0\n";
    assert_eq!(find_mount_device_in(mounts, "/home"), None);
    assert_eq!(find_mount_device_in("", "/"), None);
}

// ── path_is_readonly_in: immutable-system detection (pure) ──

#[test]
fn test_readonly_normal_system_is_rw() {
    // Ordinary system: root is rw, /usr has no separate mount → resolves to /.
    let mounts = "\
/dev/sda2 / ext4 rw,relatime 0 0
/dev/sda3 /home ext4 rw,relatime 0 0
";
    assert_eq!(path_is_readonly_in(mounts, "/usr"), Some(false));
}

#[test]
fn test_readonly_dedicated_usr_mount_wins() {
    // Immutable-style layout: /usr is its own read-only mount. Longest-prefix
    // match must pick /usr (ro), not the rw root.
    let mounts = "\
/dev/sda2 / ext4 rw,relatime 0 0
/dev/sda4 /usr ext4 ro,relatime 0 0
";
    assert_eq!(path_is_readonly_in(mounts, "/usr"), Some(true));
}

#[test]
fn test_readonly_root_ro_propagates() {
    // SteamOS-style: the whole rootfs is ro and /usr has no separate mount.
    let mounts = "/dev/sda2 / btrfs ro,relatime 0 0\n";
    assert_eq!(path_is_readonly_in(mounts, "/usr"), Some(true));
}

#[test]
fn test_readonly_ro_token_is_exact() {
    // `errors=remount-ro` and `relatime` must NOT be read as a read-only
    // flag — only the standalone `ro` token counts.
    let mounts = "/dev/sda2 / ext4 rw,errors=remount-ro,relatime 0 0\n";
    assert_eq!(path_is_readonly_in(mounts, "/usr"), Some(false));
}

#[test]
fn test_readonly_no_covering_mount_is_none() {
    // Nothing covers the path (no root, no /usr) → None, so the live
    // detector defaults to "not read-only" and never false-positives.
    let mounts = "proc /proc proc rw 0 0\n";
    assert_eq!(path_is_readonly_in(mounts, "/usr"), None);
    assert_eq!(path_is_readonly_in("", "/usr"), None);
}

#[test]
fn test_readonly_the_more_specific_mount_wins_whatever_the_order() {
    // /usr listed before /: the shorter mount does not take its place.
    let mounts = "\
/dev/sda4 /usr ext4 ro,relatime 0 0
/dev/sda2 / ext4 rw,relatime 0 0
";
    assert_eq!(path_is_readonly_in(mounts, "/usr"), Some(true));
    // The same mount point twice: the later one is what is mounted there.
    let over = "\
/dev/sda4 /usr ext4 ro 0 0
tmpfs /usr tmpfs rw 0 0
";
    assert_eq!(path_is_readonly_in(over, "/usr"), Some(false));
}

#[test]
fn test_readonly_a_line_needs_its_options_and_no_more() {
    // Four fields are enough: device, mount point, type, options.
    assert_eq!(
        path_is_readonly_in("tmpfs /usr tmpfs ro\n", "/usr"),
        Some(true)
    );
    // Fewer are not a mount.
    assert_eq!(path_is_readonly_in("tmpfs /usr tmpfs\n", "/usr"), None);
    assert_eq!(path_is_readonly_in("garbage\n", "/usr"), None);
}

#[test]
fn test_readonly_no_false_prefix_match() {
    // A mount at /usrlocal must not be treated as covering /usr.
    let mounts = "\
/dev/sda2 / ext4 rw 0 0
/dev/sda5 /usrlocal ext4 ro 0 0
";
    assert_eq!(path_is_readonly_in(mounts, "/usr"), Some(false));
}

#[test]
fn test_flatpak_and_snap_are_announced_only_where_they_will_be_started() {
    assert_eq!(
        has_flatpak(),
        crate::utils::resolve_trusted("flatpak").is_some()
    );
    assert_eq!(has_snap(), crate::utils::resolve_trusted("snap").is_some());
}
