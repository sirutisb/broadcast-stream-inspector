mod coverage;
mod mpv;

use std::{
    ffi::{CStr, CString},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use broadcast_stream_inspector::Capture;
use broadcast_stream_inspector::model::{Component, Service, ServiceKey};
use coverage::{Ranges, recorded_ranges};
use eframe::egui::{self, Color32, ColorImage, TextureHandle, Ui};

use super::design::{ALERT, INK, LINE, PAPER, SURFACE, TEAL, mono, semibold};
use mpv::{Mpv, PlaybackEvent};

#[derive(Clone, Default, PartialEq)]
struct Timeline {
    position: f64,
    duration: Option<f64>,
    seekable: bool,
    ranges: Option<Ranges>,
    paused: bool,
    ended: bool,
    has_audio: bool,
}

impl Timeline {
    fn replay_start(&self) -> Option<f64> {
        let start = *self.ranges.as_deref()?.first()?.start();
        self.can_seek(start).then_some(start)
    }

    fn can_seek(&self, time: f64) -> bool {
        self.seekable
            && self.duration.is_some_and(|d| (0.0..=d).contains(&time))
            && self
                .ranges
                .as_deref()
                .unwrap_or_default()
                .iter()
                .any(|r| r.contains(&time))
    }
}

#[derive(Default)]
struct Snapshot {
    frame: Option<ColorImage>,
    timeline: Timeline,
    error: Option<String>,
    seek_error: Option<String>,
}

enum Control {
    Pause(bool),
    Seek(f64),
    Volume(u8),
    Replay,
}

pub(super) struct Player {
    pub service: ServiceKey,
    pub pid: u16,
    label: &'static str,
    controls: mpsc::Sender<Control>,
    snapshot: Arc<Mutex<Snapshot>>,
    texture: Option<TextureHandle>,
    scrub: Option<f64>,
    volume: u8,
    reveal: bool,
}

impl Player {
    pub(super) fn start(
        ctx: &egui::Context,
        capture: Arc<Capture>,
        service: &Service,
        component: &Component,
        unavailable: Option<&str>,
    ) -> Self {
        let (controls, receive) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(Snapshot {
            error: unavailable.map(str::to_owned),
            ..Snapshot::default()
        }));
        let pid = component.pid;
        if unavailable.is_none() {
            let service_pids = service.components.iter().map(|item| item.pid).collect();
            let snapshot = Arc::clone(&snapshot);
            let ctx = ctx.clone();
            thread::spawn(move || {
                if let Err(error) = play(capture, pid, service_pids, receive, &snapshot, || {
                    ctx.request_repaint()
                }) {
                    snapshot.lock().unwrap().error = Some(error);
                    ctx.request_repaint();
                }
            });
        }
        Self {
            service: service.key,
            pid,
            label: component.label,
            controls,
            snapshot,
            texture: None,
            scrub: None,
            volume: 100,
            reveal: true,
        }
    }

    /// Returns whether Close was pressed.
    pub(super) fn show(&mut self, ui: &mut Ui) -> bool {
        let (frame, timeline, error, seek_error) = {
            let mut snapshot = self.snapshot.lock().unwrap();
            (
                snapshot.frame.take(),
                snapshot.timeline.clone(),
                snapshot.error.clone(),
                snapshot.seek_error.clone(),
            )
        };
        if let Some(frame) = frame {
            let options = egui::TextureOptions::LINEAR;
            if let Some(texture) = &mut self.texture {
                texture.set(frame, options);
            } else {
                self.texture = Some(ui.ctx().load_texture("video", frame, options));
            }
        }

        ui.add_space(8.0);
        ui.separator();
        let mut close = false;
        let header = ui.horizontal(|ui| {
            ui.label(semibold(self.label));
            ui.weak(mono(format!("PID {}", self.pid)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.button("Close").clicked();
            });
        });
        if let Some(error) = error {
            self.texture = None;
            let message = ui.colored_label(ALERT, error);
            if std::mem::take(&mut self.reveal) {
                ui.scroll_to_rect(header.response.rect.union(message.rect), None);
            }
            return close;
        }

        let width = ui.available_width();
        let viewport_height = ui.clip_rect().height();
        // Leave room for the component rows and controls when the window is short.
        let height = (width * 9.0 / 16.0)
            .min(viewport_height * 0.53)
            .min((viewport_height - 220.0).max(120.0));
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
        ui.painter().rect_filled(rect, 0.0, INK);
        if let Some(texture) = &self.texture {
            let video = egui::Rect::from_center_size(
                rect.center(),
                egui::vec2(height * 16.0 / 9.0, height),
            );
            ui.painter().image(
                texture.id(),
                video,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Opening video…",
                egui::FontId::proportional(14.0),
                PAPER,
            );
        }

        let controls = egui::Frame::new()
            .fill(SURFACE)
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.set_width((width - 16.0).max(0.0));
                ui.visuals_mut().widgets.inactive.bg_fill = LINE;
                let ready = self.texture.is_some();
                ui.horizontal(|ui| {
                    let play_label = if timeline.ended {
                        "Replay"
                    } else if timeline.paused {
                        "Play"
                    } else {
                        "Pause"
                    };
                    if ui
                        .add_enabled(
                            ready && (!timeline.ended || timeline.replay_start().is_some()),
                            egui::Button::new(play_label),
                        )
                        .clicked()
                    {
                        let control = if timeline.ended {
                            Control::Replay
                        } else {
                            Control::Pause(!timeline.paused)
                        };
                        let _ = self.controls.send(control);
                    }
                    ui.label(mono(format_time(self.scrub.unwrap_or(timeline.position))));
                    if let Some(duration) = timeline.duration {
                        ui.weak(mono(format!("/ {}", format_time(duration))));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().slider_width = 66.0;
                        let volume = egui::Slider::new(&mut self.volume, 0..=100)
                            .show_value(false)
                            .trailing_fill(true)
                            .text("Volume");
                        if ui
                            .add_enabled(ready && timeline.has_audio, volume)
                            .changed()
                        {
                            let _ = self.controls.send(Control::Volume(self.volume));
                        }
                    });
                });
                self.seek_bar(ui, &timeline, ready);
                let legend = match timeline.ranges.as_deref() {
                    None => "Checking recorded timestamps…",
                    Some([]) => "No seekable video timestamps found",
                    Some(_) if !timeline.seekable => "Seeking unavailable",
                    Some(_) => "Green marks seekable video",
                };
                if let Some(message) = seek_error {
                    ui.colored_label(ALERT, message);
                } else {
                    ui.weak(legend);
                }
            });
        if std::mem::take(&mut self.reveal) {
            ui.scroll_to_rect(header.response.rect.union(controls.response.rect), None);
        }
        close
    }
    fn seek_bar(&mut self, ui: &mut Ui, timeline: &Timeline, ready: bool) {
        let duration = timeline.duration.unwrap_or_default();
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 22.0),
            egui::Sense::click_and_drag(),
        );
        let rail = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 6.0));
        ui.painter().rect_filled(rail, 2.0, LINE);
        if duration > 0.0 && rect.width() > 0.0 {
            let x =
                |time: f64| rect.left() + rect.width() * (time / duration).clamp(0.0, 1.0) as f32;
            if timeline.seekable {
                for range in timeline.ranges.as_deref().unwrap_or_default() {
                    let mut segment = rail;
                    segment.min.x = x(*range.start());
                    segment.max.x = x(*range.end());
                    ui.painter().rect_filled(segment, 2.0, TEAL);
                }
            }
            let seconds_at =
                |pos: egui::Pos2| f64::from((pos.x - rect.left()) / rect.width()) * duration;
            if let Some(time) = response.hover_pos().map(seconds_at) {
                if ready && timeline.can_seek(time) {
                    response
                        .clone()
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(format!("Seek to {}", format_time(time)));
                } else {
                    response.clone().on_hover_text("Seeking unavailable here");
                }
            }
            let target = response
                .interact_pointer_pos()
                .map(seconds_at)
                .filter(|&t| ready && timeline.can_seek(t));
            if response.dragged() {
                self.scrub = target;
            } else if response.clicked() || response.drag_stopped() {
                self.scrub = None;
                if let Some(target) = target {
                    let _ = self.controls.send(Control::Seek(target));
                }
            }
            if ready && response.has_focus() {
                let step = ui.input(|input| {
                    i32::from(input.key_pressed(egui::Key::ArrowRight))
                        - i32::from(input.key_pressed(egui::Key::ArrowLeft))
                });
                let time = timeline.position + f64::from(step);
                if step != 0 && timeline.can_seek(time) {
                    let _ = self.controls.send(Control::Seek(time));
                }
            }
            ui.painter().circle_filled(
                egui::pos2(x(self.scrub.unwrap_or(timeline.position)), rect.center().y),
                5.0,
                INK,
            );
        }
    }
}

fn format_time(seconds: f64) -> String {
    let seconds = seconds as u64;
    let minutes = seconds / 60;
    if minutes >= 60 {
        format!("{}:{:02}:{:02}", minutes / 60, minutes % 60, seconds % 60)
    } else {
        format!("{minutes}:{:02}", seconds % 60)
    }
}

fn number<T: std::str::FromStr>(engine: &Mpv, name: &CStr) -> Option<T> {
    engine.property(name)?.parse().ok()
}

fn track_ids(engine: &Mpv, video_pid: u16, service_pids: &[u16]) -> (Option<i64>, Option<i64>) {
    let mut video = None;
    let mut audio = None;
    let count = number::<usize>(engine, c"track-list/count").unwrap_or_default();
    for index in 0..count {
        let property = |name: &str| CString::new(format!("track-list/{index}/{name}")).unwrap();
        let Some(pid) = number::<u16>(engine, &property("src-id")) else {
            continue;
        };
        match engine.property(&property("type")).as_deref() {
            Some("video") if pid == video_pid => video = number(engine, &property("id")),
            Some("audio") if audio.is_none() && service_pids.contains(&pid) => {
                audio = number(engine, &property("id"));
            }
            _ => {}
        }
    }
    (video, audio)
}

fn play(
    capture: Arc<Capture>,
    pid: u16,
    service_pids: Vec<u16>,
    controls: mpsc::Receiver<Control>,
    snapshot: &Mutex<Snapshot>,
    repaint: impl Fn(),
) -> Result<(), String> {
    let mut engine = Mpv::open(&capture.path)?;
    let mut deadline = Instant::now() + Duration::from_secs(10);
    let mut have_frame = false;
    let mut has_audio = false;
    let mut timeline = Timeline::default();
    let (range_sender, range_receiver) = mpsc::channel::<Ranges>();
    let lifetime = Arc::new(());
    let mut ranges: Option<Ranges> = None;
    let mut recorded_end: Option<f64> = None;
    loop {
        if let Ok(result) = range_receiver.try_recv() {
            recorded_end = result.iter().map(|range| *range.end()).reduce(f64::max);
            ranges = Some(result);
            if !have_frame
                && let Some(first) = ranges.as_deref().and_then(|r| r.first())
                && engine.property(c"seekable").as_deref() == Some("yes")
                && *first.start() > number(&engine, c"time-pos").unwrap_or_default()
            {
                let _ = engine.seek(*first.start());
                deadline = Instant::now() + Duration::from_secs(10);
            }
        }
        match controls.recv_timeout(Duration::from_millis(12)) {
            Ok(Control::Pause(paused)) => {
                engine.set(c"pause", if paused { "yes" } else { "no" })?
            }
            Ok(Control::Volume(volume)) => engine.set(c"volume", &volume.to_string())?,
            Ok(control @ (Control::Seek(_) | Control::Replay)) => {
                let target = match control {
                    Control::Seek(time) => timeline.can_seek(time).then_some(time),
                    _ => timeline.replay_start(),
                };
                if let Some(target) = target {
                    let error = engine.seek(target).err();
                    if error.is_none() && matches!(control, Control::Replay) {
                        engine.set(c"pause", "no")?;
                    }
                    snapshot.lock().unwrap().seek_error =
                        error.map(|e| format!("Could not seek to {} ({e})", format_time(target)));
                    repaint();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        while let Some(event) = engine.poll_event()? {
            match event {
                PlaybackEvent::Loaded => {
                    let capture = Arc::clone(&capture);
                    let sender = range_sender.clone();
                    let alive = Arc::downgrade(&lifetime);
                    let origin =
                        number::<f64>(&engine, c"demuxer-start-time").filter(|t| t.is_finite());
                    thread::spawn(move || {
                        let ranges = origin
                            .and_then(|origin| {
                                recorded_ranges(&capture, pid, origin, || alive.strong_count() == 0)
                                    .ok()
                            })
                            .unwrap_or_default();
                        let _ = sender.send(ranges);
                    });
                    let (video, audio) = track_ids(&engine, pid, &service_pids);
                    let video = video
                        .ok_or_else(|| format!("Video PID {pid} was not found by the decoder."))?;
                    engine.set(c"vid", &video.to_string())?;
                    if let Some(audio) = audio {
                        engine.set(c"aid", &audio.to_string())?;
                        has_audio = true;
                    }
                    engine.set(c"pause", "no")?;
                }
                PlaybackEvent::Ended => {
                    return Err(format!("Playback stopped for video PID {pid}."));
                }
            }
        }
        // A configured VO can request a redraw before the selected decoder delivers a frame.
        let frame = engine
            .frame()?
            .filter(|_| engine.property(c"vo-configured").as_deref() == Some("yes"));
        have_frame |= frame.is_some();
        if !have_frame && Instant::now() >= deadline {
            return Err(format!("No picture could be decoded for video PID {pid}."));
        }

        let next = Timeline {
            position: number(&engine, c"time-pos").unwrap_or_default(),
            duration: number::<f64>(&engine, c"duration")
                .filter(|d| d.is_finite() && *d > 0.0)
                .into_iter()
                .chain(recorded_end)
                .reduce(f64::max),
            ranges: ranges.clone(),
            seekable: engine.property(c"seekable").as_deref() == Some("yes"),
            paused: engine.property(c"pause").as_deref() == Some("yes"),
            ended: engine.property(c"eof-reached").as_deref() == Some("yes"),
            has_audio,
        };
        if frame.is_some() || next != timeline {
            let mut snapshot = snapshot.lock().unwrap();
            if frame.is_some() {
                snapshot.frame = frame;
            }
            snapshot.timeline = next.clone();
            timeline = next;
            drop(snapshot);
            repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, process::Command};

    use super::*;

    #[test]
    #[ignore = "requires FFmpeg and libmpv 0.42 or later"]
    fn playback_uses_the_requested_pid_in_a_service_with_two_videos() {
        let fixture = std::env::temp_dir().join(format!(
            "broadcast-stream-inspector-playback-{}.ts",
            std::process::id()
        ));
        struct RemoveFixture(PathBuf);
        impl Drop for RemoveFixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _remove = RemoveFixture(fixture.clone());
        let result = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=red:size=160x90:rate=25:duration=8",
                "-f",
                "lavfi",
                "-i",
                "color=blue:size=160x90:rate=25:duration=8",
                "-filter:v:1",
                "select=between(t\\,1\\,2)+between(t\\,5\\,6)",
                "-fps_mode:v:1",
                "passthrough",
                "-map",
                "0:v",
                "-map",
                "1:v",
                "-c:v",
                "mpeg2video",
                "-streamid",
                "0:257",
                "-streamid",
                "1:258",
                "-t",
                "8",
                "-f",
                "mpegts",
            ])
            .arg(&fixture)
            .status()
            .unwrap();
        assert!(result.success());

        for (pid, red) in [(257, true), (258, false)] {
            let (send, receive) = mpsc::channel();
            let snapshot = Mutex::new(Snapshot::default());
            thread::scope(|scope| {
                let runner = scope.spawn(|| {
                    if let Err(error) = play(
                        Arc::new(Capture::open(&fixture, |_, _| {}).unwrap()),
                        pid,
                        vec![257, 258],
                        receive,
                        &snapshot,
                        || {},
                    ) {
                        snapshot.lock().unwrap().error = Some(error);
                    }
                });
                let deadline = Instant::now() + Duration::from_secs(12);
                let mut picture = None;
                let mut indexed = None;
                let mut error = None;
                while Instant::now() < deadline {
                    {
                        let mut snapshot = snapshot.lock().unwrap();
                        error = snapshot.error.take();
                        if snapshot.timeline.ranges.is_some() {
                            indexed = Some(snapshot.timeline.clone());
                        }
                        if let Some(frame) = snapshot.frame.take() {
                            let pixel = frame.pixels
                                [frame.width() * (frame.height() / 2) + frame.width() / 2];
                            if pixel.r() > 200 || pixel.b() > 200 {
                                picture = Some(pixel);
                            }
                        }
                    }
                    if error.is_some() || (picture.is_some() && indexed.is_some()) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                let mut seek_position = None;
                if !red && picture.is_some() && indexed.is_some() {
                    send.send(Control::Pause(true)).unwrap();
                    send.send(Control::Seek(5.5)).unwrap();
                    let deadline = Instant::now() + Duration::from_secs(3);
                    while Instant::now() < deadline {
                        let position = snapshot.lock().unwrap().timeline.position;
                        if (position - 5.5).abs() < 0.15 {
                            send.send(Control::Seek(3.0)).unwrap();
                            thread::sleep(Duration::from_millis(200));
                            seek_position = Some(snapshot.lock().unwrap().timeline.position);
                            break;
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                }
                drop(send);
                runner.join().unwrap();
                assert!(error.is_none(), "PID {pid}: {error:?}");
                if !red {
                    assert!(
                        seek_position.is_some_and(|p| (p - 5.5).abs() < 0.15),
                        "expected paused video at 5.5 seconds, got {seek_position:?}"
                    );
                }
                let timeline = indexed.expect("missing timestamp index");
                assert!(timeline.duration.unwrap() > 7.0);
                for seconds in [0.5, 1.5, 3.0, 5.5, 7.0] {
                    let expected = red || seconds == 1.5 || seconds == 5.5;
                    assert_eq!(
                        timeline.can_seek(seconds),
                        expected,
                        "PID {pid} at {seconds}s: {:?}",
                        timeline.ranges
                    );
                }
                let pixel = picture.expect("no decoded picture");
                assert_eq!(pixel.r() > pixel.b(), red, "PID {pid}: {pixel:?}");
            });
        }
    }
}
