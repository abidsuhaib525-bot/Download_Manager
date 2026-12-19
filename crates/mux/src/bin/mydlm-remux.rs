//! mydlm-remux: remux video + optional audio into one file using MyDLM's own muxers.
//! MP4 (ISO-BMFF) and WebM/MKV (EBML). Usage: mydlm-remux <out> <in1> [in2]

use std::path::PathBuf;
use std::process::ExitCode;

use mydlm_media::webm::{parse_webm, WebmFile, WebmTrackType};
use mydlm_media::{parse_mp4, Handler};
use mydlm_mux::ts::mux_ts;
use mydlm_mux::webm::mux_webm;
use mydlm_mux::{mux_mp4, MuxInput};

fn is_ebml(path: &std::path::Path) -> bool {
    use std::io::Read;
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && magic == [0x1A, 0x45, 0xDF, 0xA3]
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: mydlm-remux <out> <in1> [in2]");
        return ExitCode::from(2);
    }
    let out = PathBuf::from(&args[0]);
    let inputs: Vec<PathBuf> = args[1..].iter().map(PathBuf::from).collect();
    let ebml = inputs.iter().any(|p| is_ebml(p));
    if ebml {
        run_webm(&out, &inputs)
    } else if out.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("ts")).unwrap_or(false) {
        run_ts(&out, &inputs)
    } else {
        run_mp4(&out, &inputs)
    }
}

fn run_mp4(out: &std::path::Path, inputs: &[PathBuf]) -> ExitCode {
    let mut list = Vec::new();
    let mut picked_video = false;
    let mut picked_audio = false;
    for path in inputs {
        let tracks = match parse_mp4(path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("parse {}: {e}", path.display());
                return ExitCode::from(1);
            }
        };
        for track in tracks {
            match track.handler {
                Handler::Video if !picked_video => {
                    picked_video = true;
                    list.push(MuxInput { path: path.clone(), track });
                }
                Handler::Audio if !picked_audio => {
                    picked_audio = true;
                    list.push(MuxInput { path: path.clone(), track });
                }
                _ => {}
            }
        }
    }
    if list.is_empty() {
        eprintln!("no video or audio tracks found");
        return ExitCode::from(1);
    }
    match mux_mp4(&list, out) {
        Ok(s) => {
            println!(
                "muxed mp4: {} tracks, {} samples -> {} ({} bytes)",
                s.tracks,
                s.samples,
                out.display(),
                s.bytes_written
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("mux: {e}");
            ExitCode::from(1)
        }
    }
}

fn run_webm(out: &std::path::Path, inputs: &[PathBuf]) -> ExitCode {
    let mut files: Vec<WebmFile> = Vec::new();
    for path in inputs {
        if !is_ebml(path) {
            continue;
        }
        match parse_webm(path) {
            Ok(f) => files.push(f),
            Err(e) => {
                eprintln!("parse {}: {e}", path.display());
                return ExitCode::from(1);
            }
        }
    }
    if files.is_empty() {
        eprintln!("no WebM/MKV inputs");
        return ExitCode::from(1);
    }
    let webm_codecs = files.iter().flat_map(|f| f.tracks.iter()).all(|t| {
        matches!(t.kind, WebmTrackType::Video | WebmTrackType::Audio)
            && (t.codec_id.starts_with("V_VP")
                || t.codec_id.starts_with("V_AV1")
                || t.codec_id.starts_with("A_OPUS")
                || t.codec_id.starts_with("A_VORBIS"))
    });
    let ext = out.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let doc_type = if webm_codecs && ext == "webm" { "webm" } else { "matroska" };
    let refs: Vec<&WebmFile> = files.iter().collect();
    match mux_webm(&refs, out, doc_type) {
        Ok(s) => {
            println!(
                "muxed {doc_type}: {} tracks, {} samples -> {} ({} bytes)",
                s.tracks,
                s.samples,
                out.display(),
                s.bytes_written
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("mux: {e}");
            ExitCode::from(1)
        }
    }
}

fn run_ts(out: &std::path::Path, inputs: &[PathBuf]) -> ExitCode {
    let mut list = Vec::new();
    let mut picked_video = false;
    let mut picked_audio = false;
    for path in inputs {
        let tracks = match parse_mp4(path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("parse {}: {e}", path.display());
                return ExitCode::from(1);
            }
        };
        for track in tracks {
            match track.handler {
                Handler::Video if !picked_video => {
                    picked_video = true;
                    list.push(MuxInput { path: path.clone(), track });
                }
                Handler::Audio if !picked_audio => {
                    picked_audio = true;
                    list.push(MuxInput { path: path.clone(), track });
                }
                _ => {}
            }
        }
    }
    if list.is_empty() {
        eprintln!("no H.264/AAC tracks found");
        return ExitCode::from(1);
    }
    match mux_ts(&list, out) {
        Ok(s) => {
            println!(
                "muxed ts: {} tracks, {} samples -> {} ({} bytes)",
                s.tracks,
                s.samples,
                out.display(),
                s.bytes_written
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("mux: {e}");
            ExitCode::from(1)
        }
    }
}
