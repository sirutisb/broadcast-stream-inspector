mod mpv;

use std::{
    ffi::{CStr, CString},
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use dvbviewer::model::{Component, Service, ServiceKey};
use eframe::egui::{self, Color32, ColorImage, TextureHandle, Ui};

use super::design::{ALERT, INK, LINE, PAPER, SURFACE, mono, semibold};
use mpv::{Mpv, PlaybackEvent};

#[derive(Clone, Copy, Default, PartialEq)]
struct Timeline {
    position: f64,
    duration: Option<f64>,
    seekable: bool,
    paused: bool,
    ended: bool,
    has_audio: bool,
}

#[derive(Default)]
struct Snapshot {
    frame: Option<ColorImage>,
    timeline: Timeline,
    error: Option<String>,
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
        path: PathBuf,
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
                if let Err(error) = play(path, pid, service_pids, receive, &snapshot, || {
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
        let (frame, timeline, error) = {
            let mut snapshot = self.snapshot.lock().unwrap();
            (
                snapshot.frame.take(),
                snapshot.timeline,
                snapshot.error.clone(),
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
                        .add_enabled(ready, egui::Button::new(play_label))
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
                let duration = timeline.duration.unwrap_or(0.0);
                let mut position = self.scrub.unwrap_or(timeline.position);
                ui.spacing_mut().slider_width = (ui.available_width() - 36.0).max(0.0);
                let seek = ui.add_enabled(
                    ready && timeline.seekable && duration > 0.0,
                    egui::Slider::new(&mut position, 0.0..=duration)
                        .show_value(false)
                        .trailing_fill(true)
                        .text("Seek"),
                );
                if seek.dragged() {
                    self.scrub = Some(position);
                } else if seek.drag_stopped() || seek.changed() {
                    self.scrub = None;
                    let _ = self.controls.send(Control::Seek(position));
                }
            });
        if std::mem::take(&mut self.reveal) {
            ui.scroll_to_rect(header.response.rect.union(controls.response.rect), None);
        }
        close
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
    path: PathBuf,
    pid: u16,
    service_pids: Vec<u16>,
    controls: mpsc::Receiver<Control>,
    snapshot: &Mutex<Snapshot>,
    repaint: impl Fn(),
) -> Result<(), String> {
    let mut engine = Mpv::open(&path)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut have_frame = false;
    let mut has_audio = false;
    let mut timeline = Timeline::default();
    loop {
        match controls.recv_timeout(Duration::from_millis(12)) {
            Ok(Control::Pause(paused)) => {
                engine.set(c"pause", if paused { "yes" } else { "no" })?
            }
            Ok(Control::Seek(seconds)) => engine.seek(seconds)?,
            Ok(Control::Volume(volume)) => engine.set(c"volume", &volume.to_string())?,
            Ok(Control::Replay) => {
                engine.seek(0.0)?;
                engine.set(c"pause", "no")?;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        while let Some(event) = engine.poll_event()? {
            match event {
                PlaybackEvent::Loaded => {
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
            duration: number(&engine, c"duration"),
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
            snapshot.timeline = next;
            timeline = next;
            drop(snapshot);
            repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    #[ignore = "requires FFmpeg and libmpv 0.42 or later"]
    fn playback_uses_the_requested_pid_in_a_service_with_two_videos() {
        let fixture =
            std::env::temp_dir().join(format!("dvbviewer-playback-{}.ts", std::process::id()));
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
                "color=red:size=160x90:rate=25",
                "-f",
                "lavfi",
                "-i",
                "color=blue:size=160x90:rate=25",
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
                        fixture.clone(),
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
                let mut error = None;
                while Instant::now() < deadline {
                    {
                        let mut snapshot = snapshot.lock().unwrap();
                        error = snapshot.error.take();
                        if let Some(frame) = snapshot.frame.take() {
                            let pixel = frame.pixels
                                [frame.width() * (frame.height() / 2) + frame.width() / 2];
                            if pixel.r() > 200 || pixel.b() > 200 {
                                picture = Some(pixel);
                            }
                        }
                    }
                    if error.is_some() || picture.is_some() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                drop(send);
                runner.join().unwrap();
                assert!(error.is_none(), "PID {pid}: {error:?}");
                let pixel = picture.expect("no decoded picture");
                assert_eq!(pixel.r() > pixel.b(), red, "PID {pid}: {pixel:?}");
            });
        }
    }
}
