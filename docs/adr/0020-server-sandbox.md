# 0020. Server sandbox: Firecracker microVMs with the jailer, gVisor without KVM, hardened containers in development

- **Status:** Accepted. The development stand-in is verified; the microVM tier is not built (no KVM here)
- **Date:** 2026-11-21
- **Decision:** D8, implementation plan BP-37 (server sandbox and credential isolation)
- **Owners:** Security, Platform
- **Review date:** when hosted capacity is chosen (post-development), and BP-49 (red team)

## Context

On servers, untrusted repositories run code from many tenants. CHG-032 requires:
- a microVM per run;
- started from a clean snapshot;
- destroyed afterwards;
- with no kernel shared between tenants.

CHG-038 requires the sandbox to be unprivileged, to have a system-call filter, and to have no container-runtime socket and no devices.

The plan names Firecracker with its jailer, gVisor where KVM is unavailable, and Kata Containers as the alternative. Its budget section says that under the development cap this runs in containers on the development machine.

The development machine is an Apple M1 running macOS. It has Docker Desktop, whose Linux VM offers no nested KVM. Firecracker, gVisor and Kata therefore cannot run here.

## Decision

1. **Hosted tier.** Firecracker microVMs started by the jailer.
   - **Each run** gets a VM in its own PID and network namespace, chroot, unprivileged uid and gid, and cgroup v2 limits.
   - **Disks:** the environment image is a read-only root drive. The workspace is a separate writable drive.
   - **Guest agent:** answers exec, copy-in, copy-out and snapshot over vsock.
   - **Network:** one tap device whose only route is to the egress proxy.

   `cerag_sandbox::firecracker` generates the VM configuration, the jailer arguments and the namespace commands.
2. **Without KVM** (managed Kubernetes without nested virtualisation): gVisor (`runsc`) as the container runtime, through the same container driver (`ContainerDriver::with_runtime("runsc")`).
3. **Development** (this machine): the container driver with runc on Docker Desktop's VM, hardened as follows:
   - user `nobody`, all capabilities dropped, `no-new-privileges`, the default seccomp filter;
   - a read-only root;
   - workspace and home on size-capped tmpfs mounts;
   - no host mounts and no runtime socket;
   - limits on PIDs, memory with no swap, CPU, open files and file size;
   - no network, or for proxied commands an internal network per sandbox whose only exit is a relay to the host's egress proxy.

   The containers share the Docker VM's kernel. That is the gap to CHG-032, and it stays open until the hosted tier exists.

**Credentials (SEC-030 to SEC-032).**
- **Broker:** the credential broker (`cerag_authz::broker`) holds upstream credentials and mints short-lived grants per operation, scoped to one repository and the fewest permissions.
- **Mirror:** the pull-through registry mirror (`cerag_sandbox::mirror`) exchanges a grant for a credential per upstream request. A sandbox can reach only the mirror.
- **Result:** no credential enters a sandbox, and no TLS interception is needed.

**Images (SEC-045).**
- Bases are pinned by digest.
- Builds run with no network and no pulls.
- Images are scanned by Trivy, and the gate refuses an image that has a critical vulnerability with a fix available.

## Consequences

- **Measured on the stand-in.** The escape suite for the server paths has 10 tests: metadata, host network, other sandboxes, runtime socket, devices, privileges, credentials, links and copies, limits, the mirror and images. It finds zero escapes and zero credential reads. Warm start p95 is 0.52 s and cold start p95 is 0.70 s (`docs/eval/bp37/`).
- **Not built or measured:** microVM isolation, vsock, snapshot restore of VMs, and warm pools of restored VMs. The hosted tier's cold starts will be slower than containers, which is the plan's trade-off.
- **Scan gate.** The local base image fails the scan gate. A patched base needs an image pull.
