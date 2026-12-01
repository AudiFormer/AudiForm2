// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! OpenTimelineIO (`.otio`): the open timeline format video editors
//! (Kdenlive, DaVinci Resolve, others through adapters) save, read from
//! and written to its public JSON schema.
//!
//! A `Timeline` holds a `Stack` of `Track`s. Each audio track becomes a
//! track here; its `Clip`s go in order, each `Gap` and clip moving the
//! time on, and a clip plays `source_range` (start and duration, as
//! value/rate pairs) of the file its media reference names. Transitions
//! overlap neighbours and take no time; nested stacks are left out with a
//! notice. The first video track's first file becomes the session's video
//! (its sound is on the audio tracks already). Markers come from the
//! stack and the audio tracks.
//!
//! [`export`] writes the schema versions OpenTimelineIO 0.15 and later
//! write (`Timeline.1`, `Stack.1`, `Track.1`, `Clip.2`, `Gap.1`,
//! `ExternalReference.1`, `Marker.2`), times at the session rate. What
//! OTIO has no field for (clip gain and fades, track volume, pan, solo
//! and colour, the session rate, marker kinds, the clip's other
//! settings) goes in `metadata` under `"audiform"`, which other programs
//! keep and ignore. A track's clips that overlap go on extra tracks
//! marked as part of it, as OTIO tracks play one clip at a time.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use af2_core::session::{
    Clip, ClipProps, Marker, MarkerKind, MediaItem, Session, TrackKind, VideoTrack,
};
use serde_json::{json, Map, Value};

use crate::Imported;

/// The metadata namespace for what OTIO has no field for.
const NS: &str = "audiform";

fn schema(v: &Value) -> &str {
    v["OTIO_SCHEMA"].as_str().map_or("", |s| s.split('.').next().unwrap_or(""))
}

/// A `RationalTime` in seconds.
fn secs(v: &Value) -> Option<f64> {
    let rate = v["rate"].as_f64().filter(|r| *r > 0.0)?;
    Some(v["value"].as_f64()? / rate)
}

/// A `TimeRange`: (start, duration) in seconds.
fn range(v: &Value) -> Option<(f64, f64)> {
    Some((secs(&v["start_time"])?, secs(&v["duration"])?))
}

/// A `file://` URL or a plain path, as a path.
fn url_to_path(url: &str, base: &Path) -> Option<PathBuf> {
    // A file URL is always absolute, a Windows one (file:///C:/x) too,
    // which elsewhere would read as relative.
    let p = match url.strip_prefix("file://") {
        Some(rest) => {
            let rest = percent_decode(rest);
            // file:///C:/x on Windows; file://host/x keeps the path.
            let rest = match rest.find('/') {
                Some(0) => rest,
                Some(i) => rest[i..].to_string(),
                None => rest,
            };
            let win_drive = rest.len() > 2 && rest.as_bytes()[0] == b'/' && rest.as_bytes()[2] == b':';
            return Some(PathBuf::from(if win_drive { &rest[1..] } else { rest.as_str() }));
        }
        None if url.contains("://") => return None,
        None => PathBuf::from(url),
    };
    Some(if p.is_relative() { base.join(p) } else { p })
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The media reference a clip uses (the older single one, or the active
/// one of several).
fn media_ref(clip: &Value) -> Option<&Value> {
    match clip.get("media_references").and_then(Value::as_object) {
        Some(refs) => {
            let key = clip["active_media_reference_key"].as_str().unwrap_or("DEFAULT_MEDIA");
            refs.get(key).or_else(|| refs.values().next())
        }
        None => clip.get("media_reference"),
    }
}

/// The file a clip plays, and the file's own length when it says. A
/// relative path this app wrote beside the URL is tried first, so a show
/// folder that moved still finds its audio.
fn media_of(clip: &Value, base: &Path) -> Option<(PathBuf, Option<f64>)> {
    let r = media_ref(clip)?;
    let url = r["target_url"].as_str().filter(|u| !u.is_empty())?;
    let abs = url_to_path(url, base)?;
    let path = match r["metadata"][NS]["relative_path"].as_str() {
        Some(rel) => {
            let a = abs.to_string_lossy().into_owned();
            crate::resolve(Some(&a), Some(rel), base).unwrap_or(abs)
        }
        None => abs,
    };
    let avail = range(&r["available_range"]).map(|(s, d)| s + d);
    Some((path, avail))
}

/// The session rate: the one this app wrote, else the rate of the first
/// audio clip's times when it is an audio rate, else 48 kHz.
fn session_rate(v: &Value, tracks: &[Value]) -> u32 {
    if let Some(r) = v["metadata"][NS]["rate"].as_u64().filter(|r| (1_000..=1_000_000).contains(r)) {
        return r as u32;
    }
    for tr in tracks.iter().filter(|t| t["kind"].as_str() == Some("Audio")) {
        for ch in tr["children"].as_array().into_iter().flatten() {
            if schema(ch) == "Clip" {
                let r = ch["source_range"]["duration"]["rate"].as_f64().unwrap_or(0.0);
                if (8_000.0..=384_000.0).contains(&r) && r.fract() == 0.0 {
                    return r as u32;
                }
                return 48_000;
            }
        }
    }
    48_000
}

fn markers_of(list: &Value, out: &mut Vec<Marker>) {
    for m in list.as_array().into_iter().flatten() {
        if schema(m) != "Marker" {
            continue;
        }
        let Some((time, length)) = range(&m["marked_range"]) else {
            continue;
        };
        let meta = &m["metadata"][NS];
        let kind = match meta["kind"].as_str() {
            Some(k) => MarkerKind::from_key(k),
            None if length > 0.0 => MarkerKind::Range,
            None => MarkerKind::Cue,
        };
        let name = m["name"].as_str().unwrap_or("").to_string();
        if out.iter().any(|o| o.name == name && (o.time - time).abs() < 1e-9) {
            continue;
        }
        out.push(Marker { name, time, length, kind, ext_id: None });
    }
}

/// What an `.otio` import left out, as numbers, for an app that words
/// the notices in its own language ([`import`] words them in English).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OtioImportReport {
    /// The timeline has no audio tracks.
    pub no_audio_tracks: bool,
    /// Nested sequences, generated clips and clips whose files are
    /// missing.
    pub parts_left_out: usize,
}

impl OtioImportReport {
    /// The notices in English, one line each.
    pub fn notices(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.no_audio_tracks {
            v.push("The timeline has no audio tracks.".into());
        }
        if self.parts_left_out > 0 {
            v.push(format!(
                "{} parts of the timeline (nested sequences, generated clips or missing files) were left out.",
                self.parts_left_out
            ));
        }
        v
    }
}

pub fn import(text: &str, base_dir: &Path) -> Result<Imported, String> {
    import_report(text, base_dir).map(|(i, _)| i)
}

/// [`import`], with what was left out as numbers too.
pub fn import_report(text: &str, base_dir: &Path) -> Result<(Imported, OtioImportReport), String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("This OpenTimelineIO file could not be read: {e}"))?;
    if schema(&v) != "Timeline" {
        return Err("This file is not an OpenTimelineIO timeline.".into());
    }
    let name = v["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Imported timeline");
    let tracks = v["tracks"]["children"].as_array().cloned().unwrap_or_default();
    let rate = session_rate(&v, &tracks);
    let mut s = Session::new(name, rate, 0);
    let mut markers = Vec::new();
    markers_of(&v["tracks"]["markers"], &mut markers);
    let mut media: HashMap<PathBuf, (u64, f64)> = HashMap::new();
    // The audio tracks made so far, for the extra tracks of overlapping
    // clips this app writes.
    let mut audio_ids = Vec::new();
    let mut skipped = 0;
    for tr in &tracks {
        if schema(tr) != "Track" {
            skipped += 1;
            continue;
        }
        let kind = tr["kind"].as_str().unwrap_or("Video");
        let children = tr["children"].as_array().cloned().unwrap_or_default();
        if kind == "Video" {
            if s.video.is_none() {
                let mut at = 0.0;
                for ch in &children {
                    let (_, dur) = range(&ch["source_range"]).unwrap_or((0.0, 0.0));
                    match schema(ch) {
                        "Clip" => {
                            if let Some((p, _)) = media_of(ch, base_dir) {
                                let (start, _) = range(&ch["source_range"]).unwrap_or((0.0, 0.0));
                                s.video = Some(VideoTrack { path: p, start: (at - start).max(0.0), shown: true });
                                break;
                            }
                            at += dur;
                        }
                        "Gap" => at += dur,
                        _ => {}
                    }
                }
            }
            continue;
        }
        if kind != "Audio" {
            skipped += 1;
            continue;
        }
        markers_of(&tr["markers"], &mut markers);
        let meta = &tr["metadata"][NS];
        let part_of = meta["overlap_of"].as_u64().and_then(|i| audio_ids.get(i as usize).copied());
        let t = match part_of {
            Some(t) => t,
            None => {
                let t = s.add_track_of(TrackKind::Audio);
                audio_ids.push(t);
                if let Some(track) = s.track_mut(t) {
                    if let Some(n) = tr["name"].as_str().filter(|n| !n.is_empty()) {
                        track.name = n.to_string();
                    }
                    track.mute = tr["enabled"].as_bool() == Some(false);
                    if let Some(db) = meta["volume_db"].as_f64() {
                        track.volume_db = db as f32;
                    }
                    if let Some(p) = meta["pan"].as_f64() {
                        track.pan = (p as f32).clamp(-1.0, 1.0);
                    }
                    track.solo = meta["solo"].as_bool().unwrap_or(false);
                    if let Some(c) = meta["color"].as_array().filter(|c| c.len() == 3) {
                        let ch = |i: usize| c[i].as_u64().unwrap_or(0).min(255) as u8;
                        track.color = [ch(0), ch(1), ch(2)];
                    }
                }
                t
            }
        };
        let mut at = 0.0;
        for ch in &children {
            match schema(ch) {
                "Gap" => at += range(&ch["source_range"]).map_or(0.0, |(_, d)| d),
                "Clip" => {
                    let Some((start, dur)) = range(&ch["source_range"]) else {
                        skipped += 1;
                        continue;
                    };
                    let Some((path, avail)) = media_of(ch, base_dir) else {
                        at += dur;
                        skipped += 1;
                        continue;
                    };
                    let need = avail.unwrap_or(start + dur).max(start + dur);
                    let id = match media.get_mut(&path) {
                        Some((id, len)) => {
                            *len = len.max(need);
                            *id
                        }
                        None => {
                            let id = s.alloc_id();
                            media.insert(path.clone(), (id, need));
                            s.media.push(MediaItem {
                                id,
                                name: crate::file_name(&path),
                                path: Some(path.clone()),
                                duration: need,
                                rate,
                                channels: 2,
                                ext_id: None,
                            });
                            id
                        }
                    };
                    if let Some(c) = s.add_clip(t, id, at) {
                        if let Some((ti, ci)) = s.find_clip(c) {
                            let clip = &mut s.tracks[ti].clips[ci];
                            clip.offset = start;
                            clip.length = dur;
                            if let Some(n) = ch["name"].as_str().filter(|n| !n.is_empty()) {
                                clip.name = n.to_string();
                            }
                            clip.muted = ch["enabled"].as_bool() == Some(false);
                            let meta = &ch["metadata"][NS];
                            if let Ok(p) = serde_json::from_value::<ClipProps>(meta["props"].clone()) {
                                clip.props = p;
                            }
                            clip.gain_db = meta["gain_db"].as_f64().unwrap_or(0.0) as f32;
                            clip.fade_in = meta["fade_in"].as_f64().unwrap_or(0.0).clamp(0.0, dur);
                            clip.fade_out = meta["fade_out"].as_f64().unwrap_or(0.0).clamp(0.0, dur);
                        }
                    }
                    at += dur;
                }
                // Overlaps its neighbours; no time of its own.
                "Transition" => {}
                _ => skipped += 1,
            }
        }
    }
    for m in &mut s.media {
        if let Some((_, len)) = m.path.as_ref().and_then(|p| media.get(p)) {
            m.duration = *len;
        }
    }
    s.markers = markers;
    let report = OtioImportReport {
        no_audio_tracks: audio_ids.is_empty(),
        parts_left_out: skipped,
    };
    let notices = report.notices();
    Ok((Imported { session: s, notices, base: None }, report))
}

// ---------------------------------------------------------------- export

/// What an `.otio` export could not hold.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OtioReport {
    /// Bus and MIDI tracks (OTIO has audio and video tracks only).
    pub tracks_left_out: usize,
    /// Clips whose media has no file yet.
    pub clips_without_files: usize,
    /// Overlapping clips, put on extra tracks of their own.
    pub clips_on_extra_tracks: usize,
}

impl OtioReport {
    /// One line for the user (None when nothing needs saying).
    pub fn notice(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.tracks_left_out > 0 {
            parts.push(format!("{} bus or MIDI track(s) were left out", self.tracks_left_out));
        }
        if self.clips_without_files > 0 {
            parts.push(format!("{} clip(s) with no file yet were left out", self.clips_without_files));
        }
        if self.clips_on_extra_tracks > 0 {
            parts.push(format!(
                "{} overlapping clip(s) went on extra tracks",
                self.clips_on_extra_tracks
            ));
        }
        (!parts.is_empty()).then(|| format!("In the .otio: {}.", parts.join("; ")))
    }
}

/// A `RationalTime` of `t` seconds at `rate`; whole samples are written
/// whole.
fn rt(t: f64, rate: f64) -> Value {
    let v = t * rate;
    let r = v.round();
    let v = if (v - r).abs() < 1e-6 { r } else { v };
    json!({"OTIO_SCHEMA": "RationalTime.1", "rate": rate, "value": v})
}

fn tr(start: f64, dur: f64, rate: f64) -> Value {
    json!({"OTIO_SCHEMA": "TimeRange.1", "duration": rt(dur, rate), "start_time": rt(start, rate)})
}

/// A `file://` URL for an absolute path (`file:///C:/x%20y.wav` on
/// Windows); a relative path is written as it is.
fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if !p.is_absolute() {
        return s;
    }
    let mut out = String::from("file://");
    if !s.starts_with('/') {
        out.push('/');
    }
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn gap(dur: f64, rate: f64) -> Value {
    json!({
        "OTIO_SCHEMA": "Gap.1", "metadata": {}, "name": "", "source_range": tr(0.0, dur, rate),
        "effects": [], "markers": [], "enabled": true
    })
}

fn meta(fields: Map<String, Value>) -> Value {
    let mut m = Map::new();
    m.insert(NS.into(), Value::Object(fields));
    Value::Object(m)
}

fn clip_json(c: &Clip, m: &MediaItem, path: &Path, dir: &Path, rate: f64) -> Value {
    let mut refmeta = Map::new();
    if let Some(rel) = crate::paths::relative(path, dir) {
        refmeta.insert("relative_path".into(), rel.into());
    }
    let mut reference = json!({
        "OTIO_SCHEMA": "ExternalReference.1", "metadata": meta(refmeta), "name": m.name,
        "available_range": null, "available_image_bounds": null, "target_url": file_url(path)
    });
    if m.duration > 0.0 {
        reference["available_range"] = tr(0.0, m.duration, rate);
    }
    let mut cm = Map::new();
    cm.insert("gain_db".into(), json!(c.gain_db as f64));
    cm.insert("fade_in".into(), json!(c.fade_in));
    cm.insert("fade_out".into(), json!(c.fade_out));
    if c.props != ClipProps::default() {
        if let Ok(p) = serde_json::to_value(&c.props) {
            cm.insert("props".into(), p);
        }
    }
    json!({
        "OTIO_SCHEMA": "Clip.2", "metadata": meta(cm), "name": c.name,
        "source_range": tr(c.offset, c.length, rate), "effects": [], "markers": [],
        "enabled": !c.muted,
        "media_references": {"DEFAULT_MEDIA": reference},
        "active_media_reference_key": "DEFAULT_MEDIA"
    })
}

fn marker_json(mk: &Marker, rate: f64) -> Value {
    let color = match mk.kind {
        MarkerKind::Chapter => "BLUE",
        MarkerKind::AdSlot => "ORANGE",
        MarkerKind::SocialClip => "PURPLE",
        MarkerKind::Range => "GREEN",
        _ => "RED",
    };
    let mut m = Map::new();
    m.insert("kind".into(), mk.kind.key().into());
    json!({
        "OTIO_SCHEMA": "Marker.2", "metadata": meta(m), "name": mk.name,
        "color": color, "marked_range": tr(mk.time, mk.length.max(0.0), rate)
    })
}

/// The session as an OTIO timeline; media paths relative to `dir` (the
/// `.otio`'s folder) go beside the absolute URLs.
pub fn to_value(s: &Session, dir: &Path) -> (Value, OtioReport) {
    let rate = s.rate.max(1) as f64;
    let mut report = OtioReport::default();
    let mut out_tracks = Vec::new();
    let end = s.duration();
    if let Some(v) = &s.video {
        let mut children = Vec::new();
        if v.start > 0.0 {
            children.push(gap(v.start, rate));
        }
        let from = (-v.start).max(0.0);
        let len = (end - v.start.max(0.0)).max(1.0 / rate);
        children.push(json!({
            "OTIO_SCHEMA": "Clip.2", "metadata": {}, "name": crate::file_name(&v.path),
            "source_range": tr(from, len, rate), "effects": [], "markers": [], "enabled": true,
            "media_references": {"DEFAULT_MEDIA": {
                "OTIO_SCHEMA": "ExternalReference.1", "metadata": {}, "name": crate::file_name(&v.path),
                "available_range": null, "available_image_bounds": null, "target_url": file_url(&v.path)}},
            "active_media_reference_key": "DEFAULT_MEDIA"
        }));
        out_tracks.push(json!({
            "OTIO_SCHEMA": "Track.1", "metadata": {}, "name": "Video", "source_range": null,
            "effects": [], "markers": [], "enabled": true, "children": children, "kind": "Video"
        }));
    }
    let mut n_audio = 0u64;
    for t in &s.tracks {
        if t.kind != TrackKind::Audio {
            report.tracks_left_out += 1;
            continue;
        }
        let mut clips: Vec<(&Clip, &MediaItem, &Path)> = Vec::new();
        for c in &t.clips {
            match s.media(c.media).and_then(|m| m.path.as_deref().map(|p| (m, p))) {
                Some((m, p)) => clips.push((c, m, p)),
                None => report.clips_without_files += 1,
            }
        }
        clips.sort_by(|a, b| a.0.start.total_cmp(&b.0.start));
        // Lanes: the track, then extra tracks for clips that overlap.
        let mut lanes: Vec<(f64, Vec<Value>)> = vec![(0.0, Vec::new())];
        let eps = 0.5 / rate;
        for (c, m, p) in clips {
            let lane = match lanes.iter().position(|(e, _)| *e <= c.start + eps) {
                Some(i) => i,
                None => {
                    lanes.push((0.0, Vec::new()));
                    lanes.len() - 1
                }
            };
            if lane > 0 {
                report.clips_on_extra_tracks += 1;
            }
            let (e, children) = &mut lanes[lane];
            if c.start - *e > eps {
                children.push(gap(c.start - *e, rate));
            }
            children.push(clip_json(c, m, p, dir, rate));
            *e = c.start.max(*e) + c.length;
        }
        for (i, (_, children)) in lanes.into_iter().enumerate() {
            let mut tm = Map::new();
            if i == 0 {
                tm.insert("volume_db".into(), json!(t.volume_db as f64));
                tm.insert("pan".into(), json!(t.pan as f64));
                tm.insert("solo".into(), json!(t.solo));
                tm.insert("color".into(), json!(t.color));
            } else {
                tm.insert("overlap_of".into(), json!(n_audio));
            }
            let name = if i == 0 { t.name.clone() } else { format!("{} ({})", t.name, i + 1) };
            out_tracks.push(json!({
                "OTIO_SCHEMA": "Track.1", "metadata": meta(tm), "name": name, "source_range": null,
                "effects": [], "markers": [], "enabled": !t.mute, "children": children, "kind": "Audio"
            }));
        }
        n_audio += 1;
    }
    let markers: Vec<Value> = s.markers.iter().map(|m| marker_json(m, rate)).collect();
    let mut tl = Map::new();
    tl.insert("rate".into(), json!(s.rate));
    let v = json!({
        "OTIO_SCHEMA": "Timeline.1", "metadata": meta(tl), "name": s.name,
        "global_start_time": null,
        "tracks": {
            "OTIO_SCHEMA": "Stack.1", "metadata": {}, "name": "tracks", "source_range": null,
            "effects": [], "markers": markers, "enabled": true, "children": out_tracks
        }
    });
    (v, report)
}

/// Writes the session as an `.otio` file, a copy for video editors.
pub fn export(s: &Session, path: &Path) -> Result<OtioReport, String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let dir = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir().map(|c| c.join(dir)).unwrap_or_else(|_| dir.to_path_buf())
    };
    let (v, report) = to_value(s, &dir);
    let text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    crate::paths::write_atomic(path, text.as_bytes())?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "OTIO_SCHEMA": "Timeline.1", "name": "Episode 4",
      "tracks": {"OTIO_SCHEMA": "Stack.1", "children": [
        {"OTIO_SCHEMA": "Track.1", "kind": "Video", "name": "V1", "children": [
          {"OTIO_SCHEMA": "Clip.2", "name": "cam", "source_range": {"OTIO_SCHEMA": "TimeRange.1",
            "start_time": {"OTIO_SCHEMA": "RationalTime.1", "value": 0, "rate": 25},
            "duration": {"OTIO_SCHEMA": "RationalTime.1", "value": 250, "rate": 25}},
           "media_references": {"DEFAULT_MEDIA": {"OTIO_SCHEMA": "ExternalReference.1", "target_url": "file:///C:/shows/cam%20a.mp4"}},
           "active_media_reference_key": "DEFAULT_MEDIA"}]},
        {"OTIO_SCHEMA": "Track.1", "kind": "Audio", "name": "Host", "children": [
          {"OTIO_SCHEMA": "Gap.1", "source_range": {"start_time": {"value": 0, "rate": 48000}, "duration": {"value": 96000, "rate": 48000}}},
          {"OTIO_SCHEMA": "Clip.1", "name": "intro", "source_range": {
            "start_time": {"value": 48000, "rate": 48000}, "duration": {"value": 144000, "rate": 48000}},
           "media_reference": {"OTIO_SCHEMA": "ExternalReference.1", "target_url": "audio/host.wav",
             "available_range": {"start_time": {"value": 0, "rate": 48000}, "duration": {"value": 4800000, "rate": 48000}}}},
          {"OTIO_SCHEMA": "Transition.1"},
          {"OTIO_SCHEMA": "Clip.1", "name": "outro", "enabled": false, "source_range": {
            "start_time": {"value": 0, "rate": 30}, "duration": {"value": 60, "rate": 30}},
           "media_reference": {"OTIO_SCHEMA": "ExternalReference.1", "target_url": "audio/host.wav"}}
        ]},
        {"OTIO_SCHEMA": "Stack.1", "children": []}
      ]}
    }"#;

    #[test]
    fn audio_tracks_clips_gaps_and_the_video_come_across() {
        let im = import(SAMPLE, Path::new("C:/shows")).unwrap();
        let s = im.session;
        assert_eq!(s.name, "Episode 4");
        assert_eq!(s.rate, 48_000);
        assert_eq!(s.tracks.len(), 1);
        let t = &s.tracks[0];
        assert_eq!(t.name, "Host");
        assert_eq!(t.clips.len(), 2);
        let (a, b) = (&t.clips[0], &t.clips[1]);
        // After a 2 s gap: 1 s into the file, 3 s long.
        assert_eq!((a.start, a.offset, a.length), (2.0, 1.0, 3.0));
        assert_eq!(a.name, "intro");
        // Right after it (the transition takes no time), muted.
        assert_eq!((b.start, b.length, b.muted), (5.0, 2.0, true));
        assert_eq!(s.media.len(), 1, "one file, used twice");
        assert_eq!(s.media[0].duration, 100.0, "the file's own length");
        assert!(s.media[0].path.as_ref().unwrap().ends_with("audio/host.wav"));
        let v = s.video.unwrap();
        assert_eq!(v.path, PathBuf::from("C:/shows/cam a.mp4"));
        assert_eq!(im.notices.len(), 1, "{:?}", im.notices);
    }

    #[test]
    fn not_a_timeline_says_so() {
        assert!(import(r#"{"OTIO_SCHEMA": "Clip.1"}"#, Path::new(".")).is_err());
        assert!(import("nope", Path::new(".")).is_err());
    }

    fn root() -> PathBuf {
        if cfg!(windows) { PathBuf::from(r"C:\Shows\Ep 5") } else { PathBuf::from("/shows/Ep 5") }
    }

    /// Two files, two audio tracks, a bus, gaps, gain, fades, markers.
    fn demo(rate: u32) -> Session {
        let dir = root();
        let mut s = Session::new("Ep 5: the return", rate, 0);
        let file = |s: &mut Session, name: &str, path: PathBuf, dur: f64| {
            let id = s.alloc_id();
            s.media.push(MediaItem { id, name: name.into(), path: Some(path), duration: dur, rate, channels: 2, ext_id: None });
            id
        };
        let host = file(&mut s, "host", dir.join("Audio").join("host take.wav"), 600.0);
        let bed = file(&mut s, "bed", root().parent().unwrap().join("Music").join("bed#1.wav"), 120.0);
        let a = s.add_track();
        let b = s.add_track();
        s.add_track_of(TrackKind::Bus);
        let put = |s: &mut Session, t, m, start: f64, offset: f64, length: f64| {
            let c = s.add_clip(t, m, start).unwrap();
            let (ti, ci) = s.find_clip(c).unwrap();
            let clip = &mut s.tracks[ti].clips[ci];
            clip.offset = offset;
            clip.length = length;
            ti * 100 + ci
        };
        put(&mut s, a, host, 1.5, 10.0, 20.0);
        put(&mut s, a, host, 30.0, 40.0, 5.25);
        put(&mut s, b, bed, 0.0, 0.0, 60.0);
        {
            let c = &mut s.tracks[0].clips[0];
            c.gain_db = -3.5;
            c.fade_in = 0.5;
            c.fade_out = 1.25;
            c.name = "Opening".into();
            c.props.reversed = true;
        }
        s.tracks[1].clips[0].muted = true;
        s.tracks[0].name = "Host".into();
        s.tracks[0].volume_db = -2.0;
        s.tracks[0].pan = 0.25;
        s.tracks[1].mute = true;
        s.tracks[1].solo = true;
        s.markers.push(Marker { name: "Intro".into(), time: 1.5, length: 0.0, kind: MarkerKind::Cue, ext_id: None });
        s.markers.push(Marker { name: "Part 2".into(), time: 30.0, length: 0.0, kind: MarkerKind::Chapter, ext_id: None });
        s.markers.push(Marker { name: "Ad".into(), time: 25.0, length: 4.0, kind: MarkerKind::AdSlot, ext_id: None });
        s
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn round_trip(s: &Session) -> (Session, Value, OtioReport) {
        let (v, rep) = to_value(s, &root());
        let text = serde_json::to_string_pretty(&v).unwrap();
        let back = import(&text, &root()).unwrap().session;
        (back, v, rep)
    }

    #[test]
    fn a_session_round_trips_through_otio() {
        let s = demo(48_000);
        let (back, _, rep) = round_trip(&s);
        assert_eq!(rep.tracks_left_out, 1, "the bus");
        assert_eq!(rep.clips_on_extra_tracks, 0);
        assert_eq!(back.name, s.name);
        assert_eq!(back.rate, 48_000);
        assert_eq!(back.tracks.len(), 2);
        for (t0, t1) in s.tracks.iter().zip(&back.tracks) {
            assert_eq!(t0.name, t1.name);
            assert_eq!((t0.mute, t0.solo, t0.color), (t1.mute, t1.solo, t1.color));
            assert_eq!((t0.volume_db, t0.pan), (t1.volume_db, t1.pan));
            assert_eq!(t0.clips.len(), t1.clips.len());
            for (c0, c1) in t0.clips.iter().zip(&t1.clips) {
                assert!(close(c0.start, c1.start) && close(c0.offset, c1.offset) && close(c0.length, c1.length), "{c0:?} {c1:?}");
                assert_eq!((c0.gain_db, c0.muted, &c0.name), (c1.gain_db, c1.muted, &c1.name));
                assert!(close(c0.fade_in, c1.fade_in) && close(c0.fade_out, c1.fade_out));
                assert_eq!(c0.props, c1.props);
                let (m0, m1) = (s.media(c0.media).unwrap(), back.media(c1.media).unwrap());
                assert_eq!(m0.path, m1.path);
            }
        }
        assert_eq!(back.media.len(), 2);
        assert_eq!(back.markers.len(), 3);
        for (m0, m1) in s.markers.iter().zip(&back.markers) {
            assert_eq!((&m0.name, &m0.kind), (&m1.name, &m1.kind));
            assert!(close(m0.time, m1.time) && close(m0.length, m1.length));
        }
    }

    #[test]
    fn the_file_follows_the_schema_other_editors_read() {
        let s = demo(48_000);
        let (_, v, _) = round_trip(&s);
        assert_eq!(v["OTIO_SCHEMA"], "Timeline.1");
        assert_eq!(v["tracks"]["OTIO_SCHEMA"], "Stack.1");
        let host = &v["tracks"]["children"][0];
        assert_eq!((host["OTIO_SCHEMA"].as_str(), host["kind"].as_str()), (Some("Track.1"), Some("Audio")));
        let kids = host["children"].as_array().unwrap();
        let kinds: Vec<&str> = kids.iter().map(|k| k["OTIO_SCHEMA"].as_str().unwrap()).collect();
        // A gap before each clip: 1.5 s, then 30 - 21.5 = 8.5 s.
        assert_eq!(kinds, ["Gap.1", "Clip.2", "Gap.1", "Clip.2"]);
        assert_eq!(kids[0]["source_range"]["duration"]["value"], 72_000.0);
        assert_eq!(kids[2]["source_range"]["duration"]["value"], 408_000.0);
        let clip = &kids[1];
        assert_eq!(clip["source_range"]["start_time"]["value"], 480_000.0);
        assert_eq!(clip["source_range"]["start_time"]["rate"], 48_000.0);
        let r = &clip["media_references"]["DEFAULT_MEDIA"];
        assert_eq!(r["OTIO_SCHEMA"], "ExternalReference.1");
        let url = r["target_url"].as_str().unwrap();
        assert!(url.starts_with("file:///") && url.ends_with("/Audio/host%20take.wav"), "{url}");
        assert_eq!(r["metadata"]["audiform"]["relative_path"], "Audio/host take.wav");
        assert_eq!(clip["metadata"]["audiform"]["gain_db"], -3.5);
        // The bed is outside the show folder: it climbs.
        let bed = &v["tracks"]["children"][1]["children"][0]["media_references"]["DEFAULT_MEDIA"];
        assert_eq!(bed["metadata"]["audiform"]["relative_path"], "../Music/bed#1.wav");
        assert!(bed["target_url"].as_str().unwrap().ends_with("/Music/bed%231.wav"));
        let m = &v["tracks"]["markers"][1];
        assert_eq!((m["OTIO_SCHEMA"].as_str(), m["color"].as_str()), (Some("Marker.2"), Some("BLUE")));
    }

    #[test]
    fn other_rates_round_trip_and_are_guessed_without_metadata() {
        for rate in [44_100, 96_000] {
            let mut s = demo(rate);
            // A position that is not a whole sample still comes back.
            s.tracks[0].clips[1].start = 31.123_456_789;
            let (back, mut v, _) = round_trip(&s);
            assert_eq!(back.rate, rate);
            let c = &back.tracks[0].clips[1];
            assert!(close(c.start, 31.123_456_789), "{}", c.start);
            assert_eq!(v["tracks"]["children"][0]["children"][1]["source_range"]["duration"]["rate"], rate as f64);
            // Without this app's metadata the clips' rate is the session's.
            v["metadata"] = json!({});
            let other = import(&v.to_string(), &root()).unwrap().session;
            assert_eq!(other.rate, rate);
        }
        // Times at a frame rate read as seconds.
        let text = r#"{"OTIO_SCHEMA": "Timeline.1", "tracks": {"OTIO_SCHEMA": "Stack.1", "children": [
          {"OTIO_SCHEMA": "Track.1", "kind": "Audio", "children": [
            {"OTIO_SCHEMA": "Gap.1", "source_range": {"start_time": {"value": 0, "rate": 24}, "duration": {"value": 36, "rate": 24}}},
            {"OTIO_SCHEMA": "Clip.2", "source_range": {"start_time": {"value": 12, "rate": 23.976}, "duration": {"value": 48, "rate": 24}},
             "media_references": {"DEFAULT_MEDIA": {"OTIO_SCHEMA": "ExternalReference.1", "target_url": "a.wav"}}}]}]}}"#;
        let s = import(text, Path::new("/x")).unwrap().session;
        assert_eq!(s.rate, 48_000);
        let c = &s.tracks[0].clips[0];
        assert!(close(c.start, 1.5) && close(c.length, 2.0) && close(c.offset, 12.0 / 23.976));
    }

    #[test]
    fn gaps_and_overlaps_keep_their_places() {
        let mut s = demo(48_000);
        // Overlap the second host clip with the first, and add a third
        // after a long gap.
        s.tracks[0].clips[1].start = 15.0;
        let host = s.tracks[0].clips[0].media;
        let a = s.tracks[0].id;
        s.add_clip(a, host, 200.0).unwrap();
        s.tracks[0].clips[2].length = 1.0;
        // A clip with no file yet is left out, and its place stays a gap.
        let id = s.alloc_id();
        s.media.push(MediaItem { id, name: "new".into(), path: None, duration: 3.0, rate: 48_000, channels: 1, ext_id: None });
        s.add_clip(a, id, 100.0).unwrap();
        let (back, v, rep) = round_trip(&s);
        assert_eq!(rep.clips_on_extra_tracks, 1);
        assert_eq!(rep.clips_without_files, 1);
        assert!(rep.notice().unwrap().contains("extra tracks"));
        let names: Vec<&str> = v["tracks"]["children"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Host", "Host (2)", "Track 2"]);
        assert_eq!(back.tracks.len(), 2, "the extra track joins its own");
        let mut starts: Vec<f64> = back.tracks[0].clips.iter().map(|c| c.start).collect();
        starts.sort_by(f64::total_cmp);
        assert_eq!(starts, [1.5, 15.0, 200.0]);
    }

    #[test]
    fn export_writes_a_file_that_opens() {
        let dir = std::env::temp_dir().join(format!("af2-otio-{}", crate::audfrm::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = demo(48_000);
        s.media[0].path = Some(dir.join("Audio").join("host take.wav"));
        let file = dir.join("Ep 5.otio");
        export(&s, &file).unwrap();
        let back = crate::import(&file).unwrap().session;
        assert_eq!(back.tracks[0].clips.len(), 2);
        assert_eq!(back.media(back.tracks[0].clips[0].media).unwrap().path, s.media[0].path);
        std::fs::remove_dir_all(&dir).ok();
    }
}
