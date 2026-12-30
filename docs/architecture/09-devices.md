# Devices

Where a run works, and what it can use there. This page gives the words and
the rules that hold everywhere; how each part works is in
[The Rust control plane](../server.md), under the names below.

## Words

| Word | Means | In the app |
| --- | --- | --- |
| **Host** | A physical computer. One, however many devices it carries. | Computer |
| **Device** | Anything that runs a worker and so can take a run: the user's own computer, or a container or virtual machine that a host made. A row in `runtimes`. | Computer |
| **Made device** | A device that a host made because no computer could take the work (`made_devices`). | Computer, with the one that made it |
| **Attached device** | A phone, emulator or simulator. No worker runs on it; an agent drives it from the host it is connected to (`attached_devices`). | Phone, emulator or simulator |
| **Need** | One fact a job asks for: `macos`, `isolated`, `gui`, `ios>=18` (`crates/contracts/src/needs.rs`). | The reason a run waits |
| **Engine** | What makes containers and virtual machines on a host: Docker, Apple's `container`, Tart. | Its own name |

A virtual desktop is not a device. It is a screen that a run opens beside
itself to try an app on, and no run works in it.

## Rules

1. **Needs decide, not names.** A ticket, a playbook or the agent itself says
   what the work needs. Placement picks a computer that has all of it, and the
   run says what is missing when none has.
2. **A tool, never a cage.** An agent can see which computers there are
   (`ap device list`), use another one for a moment (`ap device exec`), move
   its work there (`ap env switch`) or take a phone (`ap device attach`).
   Nothing limits it to the computer it started on.
3. **The user's own computers come first.** A device is made only when none of
   them can ever take the work, not when they are busy.
4. **One lease, one place.** A run works on one device at a time. A move
   changes that in one transaction, and until then nothing has happened.
5. **A made device is a device like any other.** It runs the same worker and
   takes work the same way. It serves one workstream and ends with it. It
   gets no vault key: its host opens what its own leases need.
6. **What a host made, it can find again.** Everything a worker makes carries
   that worker's owner id, so it is removed when nobody wants it any more, and
   another worker's is left alone.

## Parts

| Question | Where | Model |
| --- | --- | --- |
| Which computer gets a job? | `domain/placement.rs`, `domain/dispatch.rs` | `verification/routing` |
| When is a device made, and when does it end? | `domain/made_devices.rs` | `verification/routing`, `verification/switch` |
| How is it made? | `apps/worker/src/devices` | |
| How does a run move? | `domain/env_switch.rs`, `apps/worker/src/handoff.rs` | `verification/switch` |
| How does a run use another computer without moving? | `domain/reach.rs`, `crates/reach` | `verification/reach` |
| Who has a phone, emulator or simulator? | `domain/device_holds.rs`, `apps/worker/src/phones` | `verification/attached` |
| Where do a project's services run? | `apps/worker/src/services` ([Project services](08-project-services.md)) | |

**One module per engine, for everything that uses it.** `apps/worker/src/engines`
finds, starts and asks Docker, Apple's `container`, Tart and Firecracker. Made devices,
project services and virtual desktops use it and hold no engine code of their
own.

**One link between a host and a device it made** (`apps/worker/src/devices/link.rs`).
It runs over the input and output of the engine's own `exec`, so it needs no
network address and no open port, and works the same for each engine. The
device reaches the control plane and its project's services over it, and has
its host open its secrets.

## To add a way of making devices

1. Add the driver to `Driver` in `crates/contracts/src/made_devices.rs`, with
   the templates it comes with.
2. Implement `DeviceDriver` in `apps/worker/src/devices`: prepare an image,
   create, list, suspend, resume, destroy, and the command that `reach`es into
   a device. The link needs nothing but that command.
3. When it uses an engine that is not there yet, that engine's code goes in
   `apps/worker/src/engines`.

Placement, moving, services and the app follow from the template's facts and
need no change. A driver whose devices are not on a computer of the user, such
as a cloud, also needs an answer to what its host is.

An engine without an `exec` of its own, as Firecracker, brings one: its machines
start from the worker's own program, which answers over vsock with the same code
that serves `ap device exec` (`apps/worker/src/reach.rs`).
