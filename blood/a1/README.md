# Blood panel for your own A1

Read live progress in the terminal, inspect a camera still or let a trusted local agent propose a plate. The panel runs on demand. No web service, remote host or shared account is required.

| Component | Role |
| --- | --- |
| [Blood engine](../engine.blood) | Projects live readings, checks frames, normalizes meshes, builds slicing recipes and validates profiles, toolpaths, printer state and approvals |
| [Native A1 companion](src/main.rs) | Links Blood into a Rust executable that handles TLS, private storage, archives, subprocesses and submission records |
| [Studio worker](worker/) | Slices one to four registered STL meshes without network access |
| [Rust CLI](../../src/main.rs) | Submits a reviewed plate through the owner's Bambu Cloud session |

**Experimental.** The public workflow has offline tests with simulated devices and submissions. A complete live print from this distribution remains unverified. Use a supervised printer. Every account with access to your local files or shell must be trusted. The approval flags record what the operator attests. They cannot identify the person who approved a job or determine whether a bed is actually clear.

## Try the panel

Build from this branch on Unix with [Blood 0.0.26](../README.md#run), a compatible Clang, Rust with Cargo (tested with Rust 1.99), pkg-config and the OpenSSL development libraries. Run these commands from the repository root. Cargo builds and links the Blood library automatically. The first build needs access to the locked crates.

```sh
cd blood
blood test --offline --engine vm
cargo test --locked --release --manifest-path a1/Cargo.toml
cargo install --locked --path a1
a1 capabilities --json
```

Put Cargo's installation directory on PATH. The companion works independently of the standalone viewer. Neither requires a Python interpreter. The default tests use fictional data and a simulated sender. To include the two stock-profile checks and the offline archive benchmark, set `BBL_PROFILES` to Studio's local `profiles/BBL` directory and append `-- --include-ignored` to the test command. See the [native benchmarks](../NATIVE.md).

**Upgrading from the Python companion?** Keep the private state directory and attempt journal. Resolve any uncertain submission before proceeding. The previous permission flag cannot enable this build. Stop using the previous client, rebuild and pin the worker, then explicitly enable the new client if needed. Prepare a new plan and review it before any submission. Setup, worker selection and enabling require an interactive terminal. The remaining commands assume you are in `blood/a1`.

**Upgrading an existing native install?** A rebuilt cloud sender has a new file digest. Review its provenance and pin it again with the interactive enable command before requesting any new submission. Old reviews must never be reused. The permission switch applies only to the companion.

## Connect a printer

Use a private terminal and your own A1 on a trusted LAN. You need its private IPv4 address, serial, certificate SHA-256 fingerprint and local access code. Check the serial on your device. Use a fingerprint you verified independently. For example, compare against a previously trusted local certificate. If you cannot verify it, stop before entering the code. Both the camera and status reader require the pinned certificate. The status reader also checks the serial in its certificate subject using the linked OpenSSL library.

```sh
a1 setup
a1 status
a1 camera
a1 check --json
```

Setup hides each answer. It saves the device details in a local mode-0600 file under `~/.local/share/bambuprint-panel/`. The access code is stored in plain text with restricted file permissions. Keep that directory private and outside the checkout. Reconfigure if the printer or certificate changes. The reader uses local MQTT on 8883 and the camera on 6000. No Bambu Cloud sign-in is needed for those reads.

`check` reports the two observations separately and exits nonzero if either fails. Read the current image at the returned path promptly. The next camera check replaces it. A normal status or camera result never authorizes a start. Missing values are unknown. The display suppresses the job name and device ID. A photo may show your surroundings. Keep images, JSON results, job files and logs out of public issues.

## Prepare a plate

The included workflow targets **Linux x86-64, A1, hardened 0.6 mm nozzle, textured PEI, Bambu PLA Basic, one four-slot AMS and 0.24 mm layers**. Other configurations can fail the profile checks. The native Rust CLI has its own wider set of options.

Build the companion on a compatible Linux x86-64 host (Ubuntu 24.04 recommended). The worker executes a copy of this binary inside the container. Use a local Docker daemon with its default context. Build your own worker from a trusted, checksum-verified Bambu Studio Ubuntu 24.04 AppImage. The template checks target Studio 02.08.02.61. The sample Dockerfile is a starting point and has not been tested across Studio releases. Put only the verified app in an empty build directory under the name `Studio.AppImage`. Keep the image local.

```sh
docker --context default build -f worker/Dockerfile -t panel-studio /path/to/empty-directory-with-app
a1 slicer "$(docker --context default image inspect --format '{{.Id}}' panel-studio)"
a1 demo --json
```

The worker runs as the current non-root UID with no network and a read-only root filesystem. It sees a temporary job folder. The image must provide `/opt/studio` (Studio CLI), `/opt/bbl` (the stock BBL profiles), OpenSSL 3 runtime libraries, GNU timeout and xvfb-run. Only use images and Docker installations you trust. Demo slices a synthetic block and never saves a submittable job. Resolve any blocked demo before continuing.

```sh
a1 plan clip white clip.stl --json
a1 plan badge 000000 base.stl FFFFFF letters.stl --json
a1 review REF --json
a1 discard REF
```

Use one plan at a time and substitute its returned reference for `REF`. Meshes must share coordinates in millimeters. Center multipart work around X=Y=0 with the base at Z=0. The combined normalized STL limit is 12 MiB. Use distinct six-digit RGB colors matching the actual PLA trays. Review requires an exact, unique match. The worker accepts geometry only. Its profile, toolpath and clearance checks are specific to this slicer and cannot certify arbitrary G-code.

## Optional cloud submission

Starts through this companion are disabled initially. Build the Rust CLI **from this branch** and complete [its setup](../../README.md#setup) with your own account and default plugin directory. The companion checks the sender and plugin files against local hashes taken at enable time. Review your installation first. Run the following from `blood/a1` only if you intend to allow physical submissions.

```sh
a1 enable "$(command -v bambuprint)"
a1 capabilities --json
```

1. Prepare a **new** plan after enabling. Changing setup, worker image or permission invalidates previous approvals. Show the owner the name, dimensions, materials, colors, grams, duration and reference. Get explicit approval for that exact plate.
2. Run `a1 review REF --json`. Inspect the full new image at `image`. Check the physical plate and printer. If the surface is occupied or unclear, stop. The review binds the photo, plate, printer state and AMS mapping for 45 seconds.
3. Only after both checks, use the returned identifiers once with `a1 confirm REF REVIEW_ID --owner-approved --bed-clear --json`. This step can upload the plate to Bambu Cloud and start a real print. It requires a matching serial and an idle or finished cloud report. Confirm the result at the printer.
4. Check `a1 result REF --json` if interrupted. Never resend after an ambiguous result. The local attempt journal blocks further starts until the owner reconciles an uncertain outcome. Preserve the journal and check the printer and cloud history.
5. Run `a1 disable` to revoke future submissions and clear the last images. If another request holds the lock, check its outcome and verify that disable succeeds. This switch cannot cancel a submitted job or restrict direct use of the separate Rust CLI.

Plans last one hour. The workflow limits estimates to 8 hours and 250 g, allows four attempts per rolling day and spaces attempts at least three minutes apart. It checks heater targets, temperatures, alerts, nozzle and AMS state twice. A manual bed inspection remains essential. Keep the local state directory, installed plugin session and Docker access restricted to trusted users. Never expose this CLI as an unauthenticated network service.
