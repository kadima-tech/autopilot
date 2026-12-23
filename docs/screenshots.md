# Screenshots from a computer nobody is looking at

Agents run on computers whose screen is locked or asleep, and sometimes with
no display. A UI change still has to end with a screenshot. This page is the
convention that makes that work for any project, whatever it is built with.

## The rule

Evidence comes from a render that does not depend on the screen. Grabbing the
physical screen (`screencapture`, a desktop screenshot tool, a screen
recorder) is never the way: on a locked or sleeping screen it fails or returns
a blank image. The run prompt says this to every engineering agent
(`IMAGE_TOOL_PROMPT` in `crates/contracts/src/prompt_parts.rs`), in terms of
UI stacks, not of any one project.

Each project gives its own way to do it in its playbook
(`configuration.playbook.capture`, see "The project playbook" in
[design-grounding.md](design-grounding.md)): one command that writes one PNG,
with `{out}` for the file and `{route}` for the screen to show. The playbook is
in every engineering run's prompt, and a reviewer runs the same command from
the app's Check tab. A project without one is not exempt: the agent that first
needs a screenshot there finds or builds the capture for that stack, commits
whatever it had to add to the repository, and records the command so no later
run has to work it out again:

    autopilot playbook set capture --command "<command that writes {out}>" --note "caveats"

The same goes for `run` and `test`. The entry shows in the project's Settings
→ Repositories page as recorded by that run until the user changes it. A
command runs without a shell, so a pipeline goes in a script that is committed
with the change.

## What to use, by stack

| Stack | Off-screen render |
| --- | --- |
| Web app | A headless browser (Playwright, Puppeteer, `chrome --headless --screenshot`) against the running dev server or a built page. Use one the computer already has before installing another. |
| Mobile app | The simulator's or emulator's own screenshot command (`xcrun simctl io <udid> screenshot <file>`, `adb exec-out screencap -p`), which reads the device's framebuffer, not the Mac's screen. Name the run's own iOS simulator by the UDID `xcrun simctl create` printed for it, never `booted`: with several booted, `simctl` picks one, which may show another run's app. A recorded capture command is shared by every run, so its script looks the UDID up rather than fixing one. On a phone, emulator or simulator the run attached: `ap device screenshot`. |
| Native toolkit | The toolkit's offscreen, render-to-image or snapshot-test facility. Where it has none, read the frame the app itself rendered rather than the window server's picture of the window. |
| X11 / Linux GUI | A virtual framebuffer (`xvfb-run`), where that is the stack's norm. |
| Anything else | A small capture entry point in the project: a flag or script that renders the view and writes a PNG without needing the screen. |

A capture command should exit non-zero and write nothing when it has nothing
to show, and should work from a fixture when the real screen needs a server
the run does not have.

Measured on a Mac with a locked session and a sleeping display: this
repository's native capture (below), from the GUI session and from an SSH
shell; and a headless Chromium (`chrome-headless-shell --screenshot`) rendering
a page, from an SSH shell. Simulators, emulators and `xvfb` were not measured.

## The platform refuses a blank image

A screen that is locked, asleep or absent yields a picture that is fully
transparent or one flat colour and still looks like a file. So the worker
measures every image an agent publishes with `autopilot image add` (or
`autopilot screenshot`) before it is sent, whatever the project and however
the image was made, and refuses a blank one:

> `shot.png was not published: it is blank (every pixel is transparent). A
> blank image is what grabbing a screen that is locked, asleep or absent
> produces; it is not evidence. Render the view off-screen with the project's
> capture command (or build one for its UI stack), check the result, and
> publish that.`

The screenshot a reviewer's Check-tab capture returns gets the same test
before it is attached.

Blank means: no pixels, nothing opaque, one colour from edge to edge, or no
channel varying by more than three steps across the whole image (a flat fill
after lossy compression). A sparse screen (a line of text on an empty
background) is content. PNG and JPEG are measured; an image in a format the
measurement cannot read is published unmeasured. The measurement is
`autopilot_platform::screenshot` (`crates/platform/src/screenshot.rs`), the
same code this repository's native capture uses.

`autopilot image unavailable --reason "…"` remains for a genuine dead end, and
its reason says what was tried, how each attempt failed and what the stack
lacks.

## This repository, as the worked example

Autopilot's native app is GPUI, which in the pinned release has no
render-to-image. Its capture reads the frame GPUI rendered back from the
window's Metal layer; the details are in "How a window is captured" in
[architecture/03-native-surfaces.md](architecture/03-native-surfaces.md). Its
playbook entries:

```json
{
  "playbook": {
    "run": "pnpm native",
    "test": "pnpm native:test",
    "capture": "pnpm native -- --capture {out} --capture-delay-ms 4000 --exit-after-capture --capture-hidden --screen {route}"
  }
}
```

The capture works with the screen locked or asleep, exits 1 without writing a
file when the frame is blank, and prints a `capture note:` line for anything
the image does not show (a view that was still animating; a web preview WebKit
gave no snapshot for).
