//! The server tier's microVM (CHG-032; decision D8, ADR 0020): a Firecracker VM per run, started by
//! the jailer, restored from a warm snapshot of its environment image and destroyed afterwards.
//!
//! This module generates the VM configuration and the jailer's arguments. It is unit-tested only:
//! Firecracker needs Linux with KVM, which the development machine does not have, so the
//! container driver ([`crate::container`]) stands in for it (BP-37 open items).
//!
//! - **Jailer:** a new PID and network namespace, a chroot per VM, an unprivileged uid and gid,
//!   cgroup v2 limits for CPU, memory and processes, and seccomp filters (Firecracker's own).
//! - **VM:** the root file system read-only (the environment image), the workspace as a second,
//!   writable drive; no balloon device; a vsock device for the guest agent ([`crate::agent`]).
//! - **Network:** one tap device per VM, in the VM's own network namespace, whose only route is to
//!   the egress proxy. There is no route to the host or the metadata endpoint.

use serde_json::{Value, json};

/// What a VM is made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmSpec {
    /// VM id (also the jailer's id): letters, digits and `-` only.
    pub id: String,
    /// Kernel image, inside the jail.
    pub kernel: String,
    /// Root file system (the environment image), read-only.
    pub rootfs: String,
    /// Workspace drive, writable.
    pub workspace: String,
    /// vCPUs.
    pub vcpus: u32,
    /// Memory, MiB.
    pub mem_mib: u32,
    /// Tap device, or none for a VM without network.
    pub tap: Option<String>,
    /// The guest's context id on vsock.
    pub vsock_cid: u32,
}

/// Is this a safe id (it becomes a path component and a cgroup name)?
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The Firecracker configuration file (`--config-file`).
pub fn config(s: &VmSpec) -> Value {
    let mut c = json!({
        "boot-source": {
            "kernel_image_path": s.kernel,
            "boot_args": "console=ttyS0 reboot=k panic=1 pci=off ro init=/sbin/cerag-agent"
        },
        "drives": [
            { "drive_id": "rootfs", "path_on_host": s.rootfs, "is_root_device": true, "is_read_only": true },
            { "drive_id": "workspace", "path_on_host": s.workspace, "is_root_device": false, "is_read_only": false }
        ],
        "machine-config": { "vcpu_count": s.vcpus, "mem_size_mib": s.mem_mib, "smt": false, "track_dirty_pages": true },
        "vsock": { "guest_cid": s.vsock_cid, "uds_path": "/vsock.sock" },
        "network-interfaces": []
    });
    if let Some(tap) = &s.tap {
        c["network-interfaces"] = json!([{ "iface_id": "eth0", "host_dev_name": tap }]);
    }
    c
}

/// Limits the jailer applies through cgroup v2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JailLimits {
    /// Memory, bytes (VM memory plus overhead).
    pub memory_bytes: u64,
    /// CPU quota per 100 ms period, microseconds (200000: two CPUs).
    pub cpu_quota_us: u64,
    /// Processes.
    pub pids: u32,
}

/// The jailer's arguments.
pub fn jailer_args(
    s: &VmSpec,
    uid: u32,
    gid: u32,
    firecracker: &str,
    netns: Option<&str>,
    l: &JailLimits,
) -> Result<Vec<String>, String> {
    if !valid_id(&s.id) {
        return Err(format!("invalid VM id {:?}", s.id));
    }
    if uid == 0 || gid == 0 {
        return Err("the jailer must drop to an unprivileged uid and gid".into());
    }
    let mut a: Vec<String> = vec![
        "--id".into(),
        s.id.clone(),
        "--exec-file".into(),
        firecracker.into(),
        "--uid".into(),
        uid.to_string(),
        "--gid".into(),
        gid.to_string(),
        "--chroot-base-dir".into(),
        "/srv/jailer".into(),
        "--cgroup-version".into(),
        "2".into(),
        "--cgroup".into(),
        format!("memory.max={}", l.memory_bytes),
        "--cgroup".into(),
        format!("cpu.max={} 100000", l.cpu_quota_us),
        "--cgroup".into(),
        format!("pids.max={}", l.pids),
        "--new-pid-ns".into(),
    ];
    if let Some(ns) = netns {
        a.extend(["--netns".into(), format!("/var/run/netns/{ns}")]);
    }
    a.extend([
        "--".into(),
        "--config-file".into(),
        "config.json".into(),
        "--no-api".into(),
    ]);
    Ok(a)
}

/// Host network commands for a VM's namespace: a tap device whose only route goes to the egress
/// proxy's address, and nothing else (no default route, so no metadata endpoint and no host).
pub fn netns_commands(ns: &str, tap: &str, guest_net: &str, proxy_ip: &str) -> Vec<Vec<String>> {
    let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    vec![
        v(&["ip", "netns", "add", ns]),
        v(&[
            "ip", "netns", "exec", ns, "ip", "tuntap", "add", tap, "mode", "tap",
        ]),
        v(&[
            "ip", "netns", "exec", ns, "ip", "addr", "add", guest_net, "dev", tap,
        ]),
        v(&["ip", "netns", "exec", ns, "ip", "link", "set", tap, "up"]),
        v(&[
            "ip",
            "netns",
            "exec",
            ns,
            "ip",
            "route",
            "add",
            &format!("{proxy_ip}/32"),
            "dev",
            tap,
        ]),
        v(&["ip", "netns", "exec", ns, "nft", "add", "table", "inet", "cerag"]),
        v(&[
            "ip",
            "netns",
            "exec",
            ns,
            "nft",
            "add",
            "chain",
            "inet",
            "cerag",
            "out",
            "{ type filter hook forward priority 0; policy drop; }",
        ]),
        v(&[
            "ip", "netns", "exec", ns, "nft", "add", "rule", "inet", "cerag", "out", "ip", "daddr", proxy_ip,
            "tcp", "dport", "3128", "accept",
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> VmSpec {
        VmSpec {
            id: "run-1a2b".into(),
            kernel: "/vmlinux".into(),
            rootfs: "/rootfs.ext4".into(),
            workspace: "/ws.ext4".into(),
            vcpus: 2,
            mem_mib: 2048,
            tap: Some("tap0".into()),
            vsock_cid: 3,
        }
    }

    #[test]
    fn the_root_is_read_only_and_the_agent_is_on_vsock() {
        let c = config(&spec());
        assert_eq!(c["drives"][0]["is_read_only"], true);
        assert_eq!(c["drives"][1]["is_read_only"], false);
        assert_eq!(c["vsock"]["guest_cid"], 3);
        assert_eq!(c["network-interfaces"][0]["host_dev_name"], "tap0");
        assert!(c.get("balloon").is_none());
        let closed = config(&VmSpec { tap: None, ..spec() });
        assert_eq!(closed["network-interfaces"], json!([]));
    }

    #[test]
    fn the_jailer_drops_privileges_and_limits_the_vm() {
        let l = JailLimits {
            memory_bytes: 3 << 30,
            cpu_quota_us: 200_000,
            pids: 512,
        };
        let a = jailer_args(
            &spec(),
            10_000,
            10_000,
            "/usr/bin/firecracker",
            Some("vm-1a2b"),
            &l,
        )
        .unwrap()
        .join(" ");
        for want in [
            "--uid 10000",
            "--gid 10000",
            "--new-pid-ns",
            "--netns /var/run/netns/vm-1a2b",
            "pids.max=512",
            "cpu.max=200000 100000",
            "--no-api",
        ] {
            assert!(a.contains(want), "{want} in {a}");
        }
        assert!(jailer_args(&spec(), 0, 0, "/fc", None, &l).is_err());
        assert!(
            jailer_args(
                &VmSpec {
                    id: "../x".into(),
                    ..spec()
                },
                1,
                1,
                "/fc",
                None,
                &l
            )
            .is_err()
        );
    }

    #[test]
    fn the_namespace_routes_only_to_the_proxy() {
        let cmds = netns_commands("vm-1", "tap0", "172.30.0.2/30", "172.30.0.1");
        let text: Vec<String> = cmds.iter().map(|c| c.join(" ")).collect();
        assert!(
            text.iter()
                .any(|c| c.ends_with("route add 172.30.0.1/32 dev tap0"))
        );
        assert!(!text.iter().any(|c| c.contains("default")), "no default route");
        assert!(text.iter().any(|c| c.contains("policy drop")));
    }
}
