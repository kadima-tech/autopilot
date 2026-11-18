//! Measures an offline speech-to-text model on the commands this app is
//! given, spoken by macOS voices into files. Nothing is played and no
//! microphone is opened; the audio and the models stay out of the repository.
//!
//! ```sh
//! cargo run --release -p autopilot-voice --example stt_eval -- synth <audio-dir>
//! /usr/bin/time -l cargo run --release -p autopilot-voice --example stt_eval -- \
//!     run <family> <model-dir> <audio-dir> [threads] [tight]
//! ```
//!
//! `speed` in place of `run` skips the accuracy pass and only times the model.
//! `family` is one of `moonshine`, `moonshine-v1`, `whisper`, `transducer`,
//! `nemo-transducer`, `nemo-ctc`, `sense-voice`. Every clip goes the way the
//! app sends it: through the capture pipeline on the installed wake and
//! speech-detector models (turn voice mode on once to have them), with the
//! wake phrase starting the capture where a phrase begins with it. `tight`
//! hands the model the bare speech instead.
//!
//! Synthesised voices are cleaner than a person at a desk, so these numbers
//! are an upper bound on real accuracy.

use autopilot_shared::voice::models::{manifest, voice_dir};
use autopilot_shared::voice::{is_stop, strip_wake_phrase};
use autopilot_voice::audio::Clip;
use autopilot_voice::pipeline::{Pipeline, RATE};
use autopilot_voice::sherpa::{recording, SherpaStt, SherpaWake, SileroGate};
use autopilot_voice::stt::SpeechToText;
use sherpa_onnx::OfflineRecognizerConfig;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const VOICES: [&str; 8] = [
    "Samantha",
    "Daniel",
    "Karen",
    "Moira",
    "Rishi",
    "Tessa",
    "Reed (English (US))",
    "Flo (English (UK))",
];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// One or two words answering a question; the ones that must be right.
    Confirmation,
    Command,
}

struct Phrase {
    /// What `say` is given.
    spoken: &'static str,
    /// What the app should get.
    expected: &'static str,
    kind: Kind,
    /// A name that must survive, as it reads once normalised.
    name: Option<&'static str>,
}

const fn phrase(spoken: &'static str, expected: &'static str, kind: Kind) -> Phrase {
    Phrase {
        spoken,
        expected,
        kind,
        name: None,
    }
}

const fn named(spoken: &'static str, expected: &'static str, name: &'static str) -> Phrase {
    Phrase {
        spoken,
        expected,
        kind: Kind::Command,
        name: Some(name),
    }
}

const PHRASES: [Phrase; 14] = [
    phrase("yes", "yes", Kind::Confirmation),
    phrase("no", "no", Kind::Confirmation),
    phrase("stop", "stop", Kind::Confirmation),
    phrase("cancel", "cancel", Kind::Confirmation),
    phrase("approve it", "approve it", Kind::Confirmation),
    phrase("never mind", "never mind", Kind::Confirmation),
    phrase("what needs me", "what needs me", Kind::Command),
    named(
        "open the board for the autopilot project",
        "open the board for the autopilot project",
        "autopilot",
    ),
    named(
        "how is core four two six two going",
        "how is cor 4262 going",
        "cor 4 2 6 2",
    ),
    named(
        "start work on the signed CDN URLs ticket",
        "start work on the signed cdn urls ticket",
        "cdn urls",
    ),
    named(
        "show me what is blocked in Veed",
        "show me what is blocked in veed",
        "veed",
    ),
    phrase(
        "tell the project manager to prioritise the billing bug",
        "tell the project manager to prioritise the billing bug",
        Kind::Command,
    ),
    phrase(
        "Hey Autopilot, open the board",
        "open the board",
        Kind::Command,
    ),
    phrase(
        "Hey Autopilot, yes",
        "yes",
        Kind::Confirmation,
    ),
];

/// Long enough to cut 2 s, 6 s and 15 s of continuous speech from.
const LONG: &str = "Open the board for the autopilot project and show me what is blocked, \
then tell the project manager to prioritise the billing bug before the signed CDN URLs ticket, \
start work on the next task in the queue, and when the review is finished tell me what needs me \
and read out the summary of every workstream that changed since this morning.";
const LATENCY_SECONDS: [usize; 3] = [2, 6, 15];

fn wav(dir: &Path, voice: usize, phrase: usize) -> PathBuf {
    dir.join(format!("v{voice}-p{phrase}.wav"))
}

fn say(voice: &str, text: &str, to: &Path) -> bool {
    Command::new("/usr/bin/say")
        .args(["-v", voice, "--data-format=LEI16@16000", "-o"])
        .arg(to)
        .arg(text)
        .status()
        .is_ok_and(|status| status.success())
}

fn synth(dir: &Path) {
    std::fs::create_dir_all(dir).expect("the audio directory");
    for (v, voice) in VOICES.iter().enumerate() {
        for (p, phrase) in PHRASES.iter().enumerate() {
            if !say(voice, phrase.spoken, &wav(dir, v, p)) {
                println!("{voice} is not installed; skipped");
                break;
            }
        }
    }
    assert!(say(VOICES[0], LONG, &dir.join("long.wav")));
}

/// Room tone: a fixed pseudo-random hiss at `level`.
fn hiss(seconds: f32, level: f32) -> Vec<f32> {
    let mut state = 0x2545_f491u32;
    (0..(seconds * RATE as f32) as usize)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((state >> 8) as f32 / (1 << 24) as f32 * 2. - 1.) * level
        })
        .collect()
}

fn pipeline() -> Pipeline {
    let root = voice_dir().expect("a support directory");
    Pipeline::new(
        Box::new(SherpaWake::load(manifest(), &root).expect("the wake models")),
        Box::new(SileroGate::load(manifest(), &root).expect("the speech detector")),
    )
}

const NUMBERS: [(&str, &str); 10] = [
    ("zero", "0"),
    ("one", "1"),
    ("two", "2"),
    ("three", "3"),
    ("four", "4"),
    ("five", "5"),
    ("six", "6"),
    ("seven", "7"),
    ("eight", "8"),
    ("nine", "9"),
];
/// Spellings that are the same word said aloud.
const SAME: [(&str, &str); 4] = [
    ("core", "cor"),
    ("prioritize", "prioritise"),
    ("nevermind", "never mind"),
    ("okay", "ok"),
];

/// Lower-case words; digits one by one, spelled-out letters joined
/// ("C D N" is "cdn"), and "auto pilot" as one word.
fn words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut letters = String::new();
    let spaced: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let lower = spaced.replace("auto pilot", "autopilot");
    for raw in lower.split_whitespace() {
        let word = NUMBERS
            .iter()
            .chain(&SAME)
            .find(|(from, _)| *from == raw)
            .map_or(raw, |(_, to)| to);
        let single_letter = word.len() == 1 && word.chars().all(char::is_alphabetic);
        if single_letter {
            letters.push_str(word);
            continue;
        }
        if !letters.is_empty() {
            out.push(std::mem::take(&mut letters));
        }
        if word.chars().all(|c| c.is_ascii_digit()) {
            out.extend(word.chars().map(String::from));
        } else {
            out.extend(word.split(' ').map(str::to_owned));
        }
    }
    if !letters.is_empty() {
        out.push(letters);
    }
    out
}

/// Word-level edit distance.
fn errors(expected: &[String], heard: &[String]) -> usize {
    let mut row: Vec<usize> = (0..=heard.len()).collect();
    for (i, want) in expected.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, got) in heard.iter().enumerate() {
            let substituted = diagonal + usize::from(want != got);
            diagonal = row[j + 1];
            row[j + 1] = substituted.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[heard.len()]
}

fn find(dir: &Path, part: &str) -> Option<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.contains(part) && !name.ends_with(".sh"))
        .collect();
    // The quantised file when there are two.
    names.sort_by_key(|name| (!name.contains("int8"), name.len()));
    Some(dir.join(names.first()?).to_string_lossy().into_owned())
}

fn config(family: &str, dir: &Path, threads: i32) -> OfflineRecognizerConfig {
    let mut config = OfflineRecognizerConfig::default();
    let model = &mut config.model_config;
    model.tokens = find(dir, "tokens");
    model.num_threads = threads;
    model.provider = Some("cpu".into());
    match family {
        "moonshine" => {
            model.moonshine.encoder = find(dir, "encoder_model");
            model.moonshine.merged_decoder = find(dir, "decoder_model_merged");
        }
        "moonshine-v1" => {
            model.moonshine.preprocessor = find(dir, "preprocess");
            model.moonshine.encoder = find(dir, "encode.");
            model.moonshine.uncached_decoder = find(dir, "uncached_decode");
            model.moonshine.cached_decoder = find(dir, "cached_decode");
        }
        "whisper" => {
            model.whisper.encoder = find(dir, "encoder");
            model.whisper.decoder = find(dir, "decoder");
            model.whisper.language = Some("en".into());
            model.whisper.task = Some("transcribe".into());
        }
        "transducer" | "nemo-transducer" => {
            model.transducer.encoder = find(dir, "encoder");
            model.transducer.decoder = find(dir, "decoder");
            model.transducer.joiner = find(dir, "joiner");
            if family == "nemo-transducer" {
                model.model_type = Some("nemo_transducer".into());
            }
        }
        "nemo-ctc" => model.nemo_ctc.model = find(dir, "model"),
        "sense-voice" => {
            model.sense_voice.model = find(dir, "model");
            model.sense_voice.language = Some("en".into());
        }
        other => panic!("unknown family {other}"),
    }
    config
}

fn median(mut times: Vec<f32>) -> f32 {
    times.sort_by(f32::total_cmp);
    times[times.len() / 2]
}

fn load(family: &str, model_dir: &Path, threads: i32) -> SherpaStt {
    let started = Instant::now();
    let model = SherpaStt::with_config(&config(family, model_dir, threads))
        .expect("the model loads");
    println!("loaded in {:.0} ms, {threads} thread(s)", started.elapsed().as_secs_f32() * 1000.);
    model
}

fn hear(model: &SherpaStt, clip: &Clip) -> String {
    model.transcribe(clip).expect("a transcript")
}

/// How many of each phrase came out right, the names that survived, and
/// every miss as it was heard.
fn accuracy(model: &SherpaStt, audio: &Path, tight: bool) {
    let mut pipeline = (!tight).then(pipeline);
    if let Some(pipeline) = &mut pipeline {
        // A fresh wake stream drops the first words it hears.
        let warm_up = recording(&audio.join("long.wav")).expect("run synth first");
        warm_up[..4 * RATE as usize].chunks(160).for_each(|chunk| drop(pipeline.feed(chunk)));
    }

    let (mut word_errors, mut word_total, mut uncaptured) = (0, 0, Vec::new());
    let (mut after_the_wake_phrase, mut wrong, mut tally) = (Vec::new(), Vec::new(), Vec::new());
    let (mut confirmed, mut confirmations) = (0, 0);
    let mut names: Vec<(&str, usize, usize, Vec<String>)> = PHRASES
        .iter()
        .filter_map(|phrase| Some((phrase.name?, 0, 0, Vec::new())))
        .collect();
    for (p, phrase) in PHRASES.iter().enumerate() {
        let expected = words(phrase.expected);
        let (mut right, mut heard_at_all) = (0, 0);
        for (v, voice) in VOICES.iter().enumerate() {
            let Ok(speech) = recording(&wav(audio, v, p)) else {
                continue;
            };
            let after_wake = phrase.spoken.starts_with("Hey Autopilot");
            let clip = match &mut pipeline {
                Some(pipeline) => pipeline.replay(&speech, after_wake),
                None => Ok(Clip::from_mono(&speech, RATE)),
            };
            let clip = match clip {
                Ok(clip) => clip,
                Err(why) => {
                    uncaptured.push(format!("{voice}: “{}”: {why}", phrase.spoken));
                    continue;
                }
            };
            let raw = hear(model, &clip);
            if after_wake {
                after_the_wake_phrase.push(format!(
                    "  {voice}: “{}” -> {:.1} s -> “{raw}”",
                    phrase.spoken,
                    clip.seconds()
                ));
            }
            let heard = words(&strip_wake_phrase(&raw));
            let missed = errors(&expected, &heard);
            word_errors += missed;
            word_total += expected.len();
            heard_at_all += 1;
            right += usize::from(heard == expected && is_stop(&raw) == is_stop(phrase.expected));
            if let Some(name) = phrase.name {
                let entry = names.iter_mut().find(|entry| entry.0 == name).unwrap();
                entry.2 += 1;
                if heard.join(" ").contains(name) {
                    entry.1 += 1;
                } else {
                    entry.3.push(raw.clone());
                }
            }
            if missed > 0 {
                wrong.push(format!("  {voice}: “{}” -> “{raw}”", phrase.spoken));
            }
        }
        if phrase.kind == Kind::Confirmation {
            confirmed += right;
            confirmations += heard_at_all;
        }
        tally.push(format!("“{}” {right}/{heard_at_all}", phrase.spoken));
    }
    println!(
        "WER {:.1}% ({word_errors}/{word_total} words)",
        100. * word_errors as f32 / word_total.max(1) as f32
    );
    println!("confirmations right {confirmed}/{confirmations}");
    println!("word for word: {}", tally.join(", "));
    println!("not captured: {uncaptured:?}");
    println!("after the wake phrase:\n{}", after_the_wake_phrase.join("\n"));
    for (name, right, total, heard_instead) in &names {
        println!("name “{name}” {right}/{total} {heard_instead:?}");
    }
    println!("every miss:\n{}", wrong.join("\n"));
}

/// What it makes of noise, and how long 2, 6 and 15 seconds of speech take.
fn speed(model: &SherpaStt, audio: &Path) {
    for (label, noise) in [
        ("room tone", hiss(2., 0.0005)),
        ("loud hiss", hiss(2., 0.05)),
    ] {
        println!("{label} with no speech -> “{}”", hear(model, &Clip::from_mono(&noise, RATE)));
    }
    let long = recording(&audio.join("long.wav")).expect("run synth first");
    for seconds in LATENCY_SECONDS {
        let clip = Clip::from_mono(&long[..(seconds * RATE as usize).min(long.len())], RATE);
        let times = (0..5)
            .map(|_| {
                let started = Instant::now();
                hear(model, &clip);
                started.elapsed().as_secs_f32() * 1000.
            })
            .collect();
        println!("{:.1} s clip: {:.0} ms", clip.seconds(), median(times));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |ix: usize| args.get(ix).map(String::as_str);
    let threads = arg(4).and_then(|threads| threads.parse().ok()).unwrap_or(1);
    match (arg(0), arg(1), arg(2), arg(3)) {
        (Some("synth"), Some(dir), None, None) => synth(Path::new(dir)),
        (Some(task @ ("run" | "speed")), Some(family), Some(model), Some(audio)) => {
            let model = load(family, Path::new(model), threads);
            if task == "run" {
                accuracy(&model, Path::new(audio), arg(5) == Some("tight"));
            }
            speed(&model, Path::new(audio));
        }
        _ => eprintln!("usage: stt_eval synth <audio-dir> | run|speed <family> <model-dir> <audio-dir> [threads] [tight]"),
    }
}
