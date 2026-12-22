//! Saved settings (`ui-settings.json`) and the lists the window's options choose from.

use super::*;

pub(super) const ENCODERS: &[(&str, &str)] = &[
    ("av1_nvenc", "AV1 NVENC (10-bit GPU)"),
    ("hevc_nvenc", "HEVC NVENC (10-bit GPU)"),
    ("h264_nvenc", "H.264 NVENC (GPU)"),
    ("libx264", "x264 (CPU)"),
];
pub(super) const JOBS: &[(u32, &str)] = &[
    (1, "1 (single stream)"),
    (2, "2 streams"),
    (3, "3 streams"),
    (4, "4 streams (fastest)"),
];
pub(super) const QUALITY: &[(u32, &str)] = &[
    (20, "High quality (camera / raw)"),
    (23, "Balanced (web / re-encode)"),
    (26, "Compact (max space saver)"),
];
pub(super) const SPEEDS: &[(&str, &str)] = &[
    ("slow", "Slow (NVENC p7, best)"),
    ("medium", "Medium (NVENC p7)"),
    ("veryfast", "Very fast (NVENC p5)"),
];
// Keep "Move to a backup folder" at index 1: the window shows the folder line for it.
pub(super) const ORIGINALS: &[(u32, &str)] = &[
    (1, "Move to the Recycle Bin"),
    (2, "Move to a backup folder"),
    (0, "Delete permanently"),
];
pub(super) const GIFS: &[(u32, &str)] = &[
    (1, "Over 1 MB to video"),
    (5, "Over 5 MB to video"),
    (0, "All animated GIFs to video"),
    (NO_GIFS, "Keep all GIFs as GIF"),
];
pub(super) const IMAGES: &[(u32, &str)] = &[
    (2, "Visually lossless (SSIMULACRA2 ≥ 93)"),
    (3, "High quality, smaller (≥ 85)"),
    (4, "Smallest, slight banding up close (≥ 80, like Pinga)"),
    (1, "Lossless only (pixel-identical)"),
];
/// Images at the same time (`args::ALLOWED_CPU_JOBS`).
pub(super) const CPU_JOBS: &[(u32, &str)] = &[
    (0, "Automatic (cores minus one)"),
    (1, "1"),
    (2, "2"),
    (4, "4"),
    (6, "6"),
    (8, "8"),
    (12, "12"),
    (16, "16"),
    (24, "24"),
    (32, "32"),
    (48, "48"),
    (64, "64"),
    (100, "100"),
    (150, "150"),
    (200, "200"),
];
pub(super) const PDFS: &[(u32, &str)] = &[
    (1, "Visually lossless images (pages checked)"),
    (0, "Lossless only"),
];
pub(super) const AUDIO: &[(u32, &str)] = &[
    (2, "Lossy, at the Images quality level"),
    (1, "Lossless only"),
];
pub(super) const FIX_EXT: &[(u32, &str)] =
    &[(0, "Keep file names"), (1, "Rename to the real format")];
pub(super) const QUALITY_CHECK: &[(u32, &str)] = &[
    (93, "VMAF 93 (recommended)"),
    (95, "VMAF 95 (stricter)"),
    (0, "Off (preset only)"),
];

// ------------------------------------------------------------------- settings

/// Advanced settings shown on the Advanced page (flattened into `ui-settings.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct AdvancedPrefs {
    /// Advanced: GPU decoding allowed.
    pub(super) gpu_decoding: bool,
    /// Advanced: the maximum-effort parts in use (`image::Max` field names). Saved only when
    /// they differ from the default, so a better default reaches everyone who kept it.
    #[serde(skip_serializing_if = "is_default_parts")]
    pub(super) max_parts: Vec<String>,
    /// Advanced: leave out data tracks no container can carry over.
    pub(super) drop_data: bool,
    /// Advanced: remove metadata (pictures) and tag padding (audio).
    pub(super) strip: bool,
    /// Advanced: with `strip`, redo files processed without it.
    pub(super) redo_stripped: bool,
}

impl Default for AdvancedPrefs {
    fn default() -> Self {
        Self {
            gpu_decoding: true,
            max_parts: crate::image::Max::chosen()
                .names()
                .into_iter()
                .map(String::from)
                .collect(),
            drop_data: false,
            strip: false,
            redo_stripped: false,
        }
    }
}

impl AdvancedPrefs {
    pub(super) fn is_default(&self) -> bool {
        let d = Self::default();
        self.gpu_decoding == d.gpu_decoding
            && self.drop_data == d.drop_data
            && self.strip == d.strip
            && self.redo_stripped == d.redo_stripped
            && self.max_parts_sorted() == d.max_parts_sorted()
    }

    pub(super) fn max_parts_sorted(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.max_parts.iter().map(String::as_str).collect();
        v.sort_unstable();
        v
    }
}

/// Saved settings. `serde(default)`: settings from batchviproc or older versions lack the
/// newer fields, which then take their defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Prefs {
    /// The file's format version; a file without one (0) is from before 3.1 and goes through
    /// the migrations in `load`.
    #[serde(default)]
    pub(super) version: u32,
    pub(super) encoder: String,
    pub(super) concurrency: u32,
    pub(super) crf: u32,
    pub(super) preset: String,
    /// 0 = delete, 1 = Recycle Bin, 2 = backup folder.
    pub(super) originals: u32,
    /// Chosen backup folder; empty = next to the scanned folder.
    pub(super) backup_dir: String,
    pub(super) gif_min_mb: u32,
    pub(super) vmaf_floor: u32,
    /// 1 = lossless, 2 = visually lossless (93), 3 = high quality (85), 4 = smallest (80).
    pub(super) images: u32,
    /// Images at the same time; 0 = automatic.
    pub(super) cpu_jobs: u32,
    /// Each type on or off.
    pub(super) videos: bool,
    pub(super) images_on: bool,
    pub(super) audio_on: bool,
    pub(super) docs: bool,
    /// Each lossless conversion on or off.
    pub(super) conv_wav: bool,
    pub(super) conv_img: bool,
    pub(super) conv_cbr: bool,
    /// RAR -> 7z, off by default (a 7z has no recovery record).
    pub(super) conv_rar: bool,
    /// 1 = visually lossless PDF images, 0 = lossless only.
    pub(super) lossy_docs: u32,
    /// Cover art: 1 = lossless, 2 = lossy at the picture quality floor (`images`).
    pub(super) audio: u32,
    /// Folder for work files; empty = the system temp folder.
    pub(super) temp_dir: String,
    /// 1 = rename misnamed pictures (a JPEG called .png) to their real format.
    pub(super) fix_ext: u32,
    /// The side navigation shows only icons.
    pub(super) nav_compact: bool,
    /// The window's language (`i18n::Lang::code`); empty: follow Windows until one is chosen.
    pub(super) language: String,
    #[serde(flatten)]
    pub(super) advanced: AdvancedPrefs,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            encoder: "av1_nvenc".into(),
            concurrency: 4,
            crf: 23,
            preset: "slow".into(),
            originals: 1,
            backup_dir: String::new(),
            gif_min_mb: 1,
            vmaf_floor: 93,
            images: 2,
            cpu_jobs: 0,
            videos: true,
            images_on: true,
            audio_on: true,
            docs: true,
            conv_wav: true,
            conv_img: true,
            conv_cbr: true,
            conv_rar: false,
            lossy_docs: 1,
            audio: 2,
            temp_dir: String::new(),
            fix_ext: 0,
            nav_compact: false,
            language: String::new(),
            version: PREFS_VERSION,
            advanced: AdvancedPrefs::default(),
        }
    }
}

/// Position of `value` in `choices`, falling back to the position of `default`.
pub(super) fn position<K: PartialEq>(choices: &[(K, &str)], value: &K, default: &K) -> i32 {
    let find = |v: &K| choices.iter().position(|(k, _)| k == v);
    find(value).or_else(|| find(default)).unwrap_or(0) as i32
}

/// The settings file's format version (see `Prefs::version`).
pub(super) const PREFS_VERSION: u32 = 1;

/// Whether `parts` are the default maximum-effort parts (in any order).
pub(super) fn is_default_parts(parts: &[String]) -> bool {
    let sorted = |v: &[String]| {
        let mut v = v.to_vec();
        v.sort();
        v
    };
    sorted(parts) == sorted(&AdvancedPrefs::default().max_parts)
}

impl Prefs {
    /// The saved settings, and what went wrong reading them, if anything (for the log). A
    /// field of an unexpected type costs that field only; an unreadable file gives defaults.
    pub(super) fn load(path: &Path) -> (Self, Option<String>) {
        let unread = |err: &dyn std::fmt::Display| {
            let problem = format!(
                "The settings file {} could not be read ({err}); default settings are used",
                path.display()
            );
            (Self::default(), Some(problem))
        };
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return (Self::default(), None);
            }
            Err(err) => return unread(&err),
        };
        let (mut p, problem) = match serde_json::from_str::<Prefs>(&text) {
            Ok(p) => (p, None),
            Err(err) => {
                match serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&text) {
                    Ok(fields) => Self::field_by_field(fields),
                    Err(_) => return unread(&err),
                }
            }
        };
        // Older settings: "Don't process" was a quality choice, conversions one switch.
        let old: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        if p.images == 0 {
            (p.images_on, p.images) = (false, 2);
        }
        if p.audio == 0 {
            (p.audio_on, p.audio) = (false, 2);
        }
        if old.get("conv_wav").is_none()
            && old.get("convert").and_then(serde_json::Value::as_u64) == Some(0)
        {
            (p.conv_wav, p.conv_img, p.conv_cbr) = (false, false, false);
        }
        p.version = PREFS_VERSION;
        (p, problem)
    }

    /// The defaults with each saved field that reads as its type: one bad field doesn't
    /// throw away the others (the backup folder among them).
    pub(super) fn field_by_field(
        fields: serde_json::Map<String, serde_json::Value>,
    ) -> (Self, Option<String>) {
        let mut good = match serde_json::to_value(Self::default()) {
            Ok(serde_json::Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        };
        let mut bad = Vec::new();
        for (key, value) in fields {
            let mut trial = good.clone();
            trial.insert(key.clone(), value.clone());
            if serde_json::from_value::<Prefs>(serde_json::Value::Object(trial)).is_ok() {
                good.insert(key, value);
            } else {
                bad.push(key);
            }
        }
        let p = serde_json::from_value(serde_json::Value::Object(good)).unwrap_or_default();
        (
            p,
            Some(format!(
                "Some saved settings had unexpected values and are back to their defaults: {}",
                bad.join(", ")
            )),
        )
    }

    /// Written whole or not at all (a crash mid-write must not leave a cut-off file).
    pub(super) fn save(&self, path: &Path) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        crate::history::write_atomically(path, json.as_bytes())
    }

    /// Shows the selection in the window; unknown saved values (e.g. the removed OpenCL
    /// encoder) fall back to the defaults.
    pub(super) fn apply_to_window(&self, w: &AppWindow) {
        let d = Prefs::default();
        w.set_encoder_index(position(
            ENCODERS,
            &self.encoder.as_str(),
            &d.encoder.as_str(),
        ));
        w.set_jobs_index(position(JOBS, &self.concurrency, &d.concurrency));
        w.set_quality_index(position(QUALITY, &self.crf, &d.crf));
        w.set_speed_index(position(SPEEDS, &self.preset.as_str(), &d.preset.as_str()));
        w.set_originals_index(position(ORIGINALS, &self.originals, &d.originals));
        w.set_backup_dir(self.backup_dir.as_str().into());
        w.set_gifs_index(position(GIFS, &self.gif_min_mb, &d.gif_min_mb));
        w.set_check_index(position(QUALITY_CHECK, &self.vmaf_floor, &d.vmaf_floor));
        w.set_images_index(position(IMAGES, &self.images, &d.images));
        w.set_cpu_jobs_index(position(CPU_JOBS, &self.cpu_jobs, &d.cpu_jobs));
        w.set_videos_on(self.videos);
        w.set_images_on(self.images_on);
        w.set_audio_on(self.audio_on);
        w.set_docs_on(self.docs);
        w.set_conv_wav(self.conv_wav);
        w.set_conv_img(self.conv_img);
        w.set_conv_cbr(self.conv_cbr);
        w.set_conv_rar(self.conv_rar);
        w.set_pdf_index(position(PDFS, &self.lossy_docs, &d.lossy_docs));
        w.set_audio_index(position(AUDIO, &self.audio, &d.audio));
        w.set_temp_dir(self.temp_dir.as_str().into());
        w.set_fix_ext_index(position(FIX_EXT, &self.fix_ext, &d.fix_ext));
        w.set_nav_compact(self.nav_compact);
        let lang = self.lang();
        w.set_language_index(i18n::Lang::ALL.iter().position(|l| *l == lang).unwrap_or(0) as i32);
        w.set_gpu_decoding(self.advanced.gpu_decoding);
        w.set_drop_data(self.advanced.drop_data);
        w.set_strip(self.advanced.strip);
        w.set_redo_stripped(self.advanced.redo_stripped);
        let parts: Vec<AdvPart> = crate::image::Max::PARTS
            .iter()
            .map(|(name, label, detail)| AdvPart {
                name: (*name).into(),
                label: i18n::tr(label).into(),
                detail: i18n::tr(detail).into(),
                on: self.advanced.max_parts.iter().any(|p| p == name),
            })
            .collect();
        w.set_adv_parts(ModelRc::new(VecModel::from(parts)));
        w.set_adv_default(self.advanced.is_default());
    }

    pub(super) fn to_options(&self) -> Options {
        let d = Options::default();
        let non_empty = |s: &str| (!s.trim().is_empty()).then(|| PathBuf::from(s));
        let gif_min_bytes = match self.gif_min_mb {
            NO_GIFS => u64::MAX,
            mb if ALLOWED_GIF_MIN_MB.contains(&mb) => u64::from(mb) * 1024 * 1024,
            _ => d.gif_min_bytes,
        };
        let vmaf_floor = match self.vmaf_floor {
            0 => None,
            v if ALLOWED_VMAF_FLOOR.contains(&v) => Some(f64::from(v)),
            _ => d.vmaf_floor,
        };
        Options {
            crf: self.crf,
            preset: self.preset.clone(),
            encoder: self.encoder.clone(),
            concurrency: self.concurrency,
            cpu_jobs: self.cpu_jobs,
            originals: match self.originals {
                0 => Originals::Delete,
                2 => Originals::BackupFolder(non_empty(&self.backup_dir)),
                1 => Originals::RecycleBin,
                _ => d.originals,
            },
            gif_min_bytes,
            vmaf_floor,
            images: if self.images_on {
                match self.images {
                    1 => ImageMode::Lossless,
                    2..=4 => ImageMode::Lossy,
                    _ => d.images,
                }
            } else {
                ImageMode::Off
            },
            image_target: match self.images {
                3 => 85,
                4 => 80,
                _ => d.image_target,
            },
            convert: Conversions {
                wav: self.conv_wav,
                images: self.conv_img,
                cbr: self.conv_cbr,
                rar: self.conv_rar,
            },
            videos: self.videos,
            docs: self.docs,
            lossy_docs: self.lossy_docs != 0,
            audio: if self.audio_on {
                match self.audio {
                    1 => ImageMode::Lossless,
                    2 => ImageMode::Lossy,
                    _ => d.audio,
                }
            } else {
                ImageMode::Off
            },
            temp_dir: non_empty(&self.temp_dir),
            fix_ext: self.fix_ext != 0,
            gpu_decoding: self.advanced.gpu_decoding,
            max: crate::image::Max::from_names(
                &self
                    .advanced
                    .max_parts
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            ),
            drop_data: self.advanced.drop_data,
            strip: self.advanced.strip,
            redo_stripped: self.advanced.redo_stripped,
        }
        .validated()
    }
}

/// Settings-page controls pushed from the Slint UI when the user edits an option.
pub(super) struct MainPrefsPatch {
    pub(super) encoder_index: i32,
    pub(super) jobs_index: i32,
    pub(super) quality_index: i32,
    pub(super) speed_index: i32,
    pub(super) originals_index: i32,
    pub(super) gifs_index: i32,
    pub(super) check_index: i32,
    pub(super) images_index: i32,
    pub(super) cpu_jobs_index: i32,
    pub(super) pdf_index: i32,
    pub(super) audio_index: i32,
    pub(super) fix_ext_index: i32,
    pub(super) videos: bool,
    pub(super) images_on: bool,
    pub(super) audio_on: bool,
    pub(super) docs: bool,
    pub(super) conv_wav: bool,
    pub(super) conv_img: bool,
    pub(super) conv_cbr: bool,
    pub(super) conv_rar: bool,
}

/// Single source of truth for UI settings on the window thread: owns the loaded [`Prefs`] and
/// persistence path so callbacks only mutate the setting that actually changed.
pub(super) struct SettingsStore {
    path: PathBuf,
    prefs: Prefs,
    last_encoder: String,
}

impl SettingsStore {
    pub(super) fn load(path: PathBuf) -> (Self, Option<String>) {
        let (prefs, problem) = Prefs::load(&path);
        let last_encoder = prefs.encoder.clone();
        (
            Self {
                path,
                prefs,
                last_encoder,
            },
            problem,
        )
    }

    pub(super) fn prefs(&self) -> &Prefs {
        &self.prefs
    }

    pub(super) fn to_options(&self) -> Options {
        self.prefs.to_options()
    }

    pub(super) fn save(&self, engine: &crate::engine::Engine) {
        if let Err(err) = self.prefs.save(&self.path) {
            engine.log(format!(
                "Could not save the settings in {}: {err}",
                self.path.display()
            ));
        }
    }

    /// Applies main settings-page widget indices/toggles. Returns `true` when switching
    /// to/from `libx264` automatically adjusted `concurrency` and the window must re-sync.
    pub(super) fn apply_main_patch(&mut self, patch: &MainPrefsPatch) -> bool {
        let pick = |i: i32, len: usize| (i.max(0) as usize).min(len - 1);
        self.prefs.encoder = ENCODERS[pick(patch.encoder_index, ENCODERS.len())].0.into();
        self.prefs.concurrency = JOBS[pick(patch.jobs_index, JOBS.len())].0;
        self.prefs.crf = QUALITY[pick(patch.quality_index, QUALITY.len())].0;
        self.prefs.preset = SPEEDS[pick(patch.speed_index, SPEEDS.len())].0.into();
        self.prefs.originals = ORIGINALS[pick(patch.originals_index, ORIGINALS.len())].0;
        self.prefs.gif_min_mb = GIFS[pick(patch.gifs_index, GIFS.len())].0;
        self.prefs.vmaf_floor = QUALITY_CHECK[pick(patch.check_index, QUALITY_CHECK.len())].0;
        self.prefs.images = IMAGES[pick(patch.images_index, IMAGES.len())].0;
        self.prefs.cpu_jobs = CPU_JOBS[pick(patch.cpu_jobs_index, CPU_JOBS.len())].0;
        self.prefs.videos = patch.videos;
        self.prefs.images_on = patch.images_on;
        self.prefs.audio_on = patch.audio_on;
        self.prefs.docs = patch.docs;
        self.prefs.conv_wav = patch.conv_wav;
        self.prefs.conv_img = patch.conv_img;
        self.prefs.conv_cbr = patch.conv_cbr;
        self.prefs.conv_rar = patch.conv_rar;
        self.prefs.lossy_docs = PDFS[pick(patch.pdf_index, PDFS.len())].0;
        self.prefs.audio = AUDIO[pick(patch.audio_index, AUDIO.len())].0;
        self.prefs.fix_ext = FIX_EXT[pick(patch.fix_ext_index, FIX_EXT.len())].0;

        let mut adjusted = false;
        if self.last_encoder != self.prefs.encoder {
            if self.prefs.encoder == "libx264" {
                self.prefs.concurrency = 1;
                adjusted = true;
            } else if self.prefs.concurrency == 1 {
                self.prefs.concurrency = Prefs::default().concurrency;
                adjusted = true;
            }
            self.last_encoder.clone_from(&self.prefs.encoder);
        }
        adjusted
    }

    pub(super) fn set_advanced(
        &mut self,
        gpu_decoding: bool,
        drop_data: bool,
        strip: bool,
        redo_stripped: bool,
    ) {
        self.prefs.advanced.gpu_decoding = gpu_decoding;
        self.prefs.advanced.drop_data = drop_data;
        self.prefs.advanced.strip = strip;
        self.prefs.advanced.redo_stripped = redo_stripped;
    }

    /// Toggles the `Max::PARTS` entry at `index`, returning its new `on` state.
    pub(super) fn toggle_max_part(&mut self, index: usize) -> Option<bool> {
        let (name, _, _) = crate::image::Max::PARTS.get(index)?;
        let on = if let Some(pos) = self.prefs.advanced.max_parts.iter().position(|p| p == name) {
            self.prefs.advanced.max_parts.remove(pos);
            false
        } else {
            self.prefs.advanced.max_parts.push((*name).to_string());
            true
        };
        Some(on)
    }

    pub(super) fn set_nav_compact(&mut self, compact: bool) {
        self.prefs.nav_compact = compact;
    }

    pub(super) fn set_language(&mut self, lang: i18n::Lang) {
        self.prefs.language = lang.code().into();
    }

    pub(super) fn set_temp_dir(&mut self, dir: String) {
        self.prefs.temp_dir = dir;
    }

    pub(super) fn set_backup_dir(&mut self, dir: String) {
        self.prefs.backup_dir = dir;
    }

    /// Resets Settings-page choices while keeping `nav_compact`, `language`, and `advanced`.
    pub(super) fn restore_defaults(&mut self) {
        let keep_nav = self.prefs.nav_compact;
        let keep_lang = std::mem::take(&mut self.prefs.language);
        let keep_adv = std::mem::take(&mut self.prefs.advanced);
        self.prefs = Prefs {
            nav_compact: keep_nav,
            language: keep_lang,
            advanced: keep_adv,
            ..Prefs::default()
        };
        self.last_encoder.clone_from(&self.prefs.encoder);
    }

    pub(super) fn restore_advanced_defaults(&mut self) {
        self.prefs.advanced = AdvancedPrefs::default();
    }
}

/// A setting's choices as the window lists them, in the current language.
pub(super) fn labels<K>(choices: &[(K, &str)]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        choices
            .iter()
            .map(|(_, l)| SharedString::from(i18n::tr(l)))
            .collect::<Vec<_>>(),
    ))
}

impl Prefs {
    /// The language to show: the saved one, else the one Windows shows.
    pub(super) fn lang(&self) -> i18n::Lang {
        i18n::Lang::from_code(&self.language).unwrap_or_else(i18n::system)
    }
}

/// Fills every list of choices in the current language (at start and after a switch).
pub(super) fn set_choice_labels(w: &AppWindow) {
    w.set_language_options(ModelRc::new(VecModel::from(
        i18n::Lang::ALL
            .iter()
            .map(|l| SharedString::from(l.name()))
            .collect::<Vec<_>>(),
    )));
    w.set_encoder_options(labels(ENCODERS));
    w.set_jobs_options(labels(JOBS));
    w.set_quality_options(labels(QUALITY));
    w.set_speed_options(labels(SPEEDS));
    w.set_originals_options(labels(ORIGINALS));
    w.set_gifs_options(labels(GIFS));
    w.set_check_options(labels(QUALITY_CHECK));
    w.set_images_options(labels(IMAGES));
    w.set_cpu_jobs_options(labels(CPU_JOBS));
    w.set_pdf_options(labels(PDFS));
    w.set_fix_ext_options(labels(FIX_EXT));
    w.set_audio_options(labels(AUDIO));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One field of an unexpected type (an older or hand-edited file) costs that field only:
    /// the others, the backup folder above all, are kept, and the problem is reported.
    #[test]
    fn a_bad_field_doesnt_reset_the_other_settings() {
        let dir = std::env::temp_dir().join(format!("mo-prefs-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui-settings.json");
        std::fs::write(&path, r#"{"version":1,"concurrency":"four","originals":2,"backup_dir":"F:\\backup","gpu_decoding":"yes","strip":true}"#).unwrap();
        let (p, problem) = Prefs::load(&path);
        assert_eq!((p.originals, p.backup_dir.as_str()), (2, r"F:\backup"));
        assert_eq!(p.concurrency, Prefs::default().concurrency);
        assert!(
            p.advanced.gpu_decoding,
            "bad advanced field resets to its default"
        );
        assert!(p.advanced.strip, "valid flattened advanced field is kept");
        let w = problem.unwrap();
        assert!(
            w.contains("concurrency") && w.contains("gpu_decoding"),
            "{w}"
        );
        // An unreadable file: defaults, reported.
        std::fs::write(&path, "{ not json").unwrap();
        let (p, problem) = Prefs::load(&path);
        assert!(p == Prefs::default() && problem.is_some());
        // No file yet: defaults, nothing to report.
        let (_, problem) = Prefs::load(&dir.join("none.json"));
        assert!(problem.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Saved settings name their format version, and the parts of maximum effort only when
    /// they differ from the default (so a better default reaches everyone who kept it).
    #[test]
    fn saved_settings_have_a_version_and_only_changed_parts() {
        let dir = std::env::temp_dir().join(format!("mo-prefs-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui-settings.json");
        Prefs::default().save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains(r#""version": 1"#) && !text.contains("max_parts"),
            "{text}"
        );
        let custom = Prefs {
            advanced: AdvancedPrefs {
                max_parts: vec!["flac_e".into()],
                ..AdvancedPrefs::default()
            },
            ..Prefs::default()
        };
        custom.save(&path).unwrap();
        assert_eq!(Prefs::load(&path).0, custom);
        // A file from before versions: read like before, version 0.
        std::fs::write(&path, r#"{"encoder":"av1_nvenc","images":0}"#).unwrap();
        let (old, problem) = Prefs::load(&path);
        assert!(problem.is_none() && !old.images_on && old.version == PREFS_VERSION);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_saved_values_fall_back_to_defaults() {
        let d = Prefs::default();
        // e.g. the removed OpenCL encoder or an out-of-range job count
        assert_eq!(
            position(ENCODERS, &"libx264_opencl", &d.encoder.as_str()),
            0
        );
        assert_eq!(position(JOBS, &9, &d.concurrency), 3);
        assert_eq!(position(SPEEDS, &"medium", &d.preset.as_str()), 1);
        // Every count listed is one the engine takes, and the other way round.
        assert!(CPU_JOBS
            .iter()
            .map(|c| &c.0)
            .eq(crate::args::ALLOWED_CPU_JOBS));
        assert_eq!(position(CPU_JOBS, &77, &d.cpu_jobs), 0);
    }

    #[test]
    fn advanced_options_default_to_the_measured_choice() {
        // Settings saved before Advanced options existed take the defaults.
        let old: Prefs =
            serde_json::from_str(r#"{"encoder":"av1_nvenc","concurrency":2}"#).unwrap();
        assert!(old.advanced.gpu_decoding);
        assert_eq!(old.advanced.max_parts, ["png_ect"]);
        let o = old.to_options();
        assert!(o.gpu_decoding);
        assert!(!old.advanced.drop_data && !o.drop_data && !old.advanced.strip && !o.strip);
        assert_eq!(o.max, crate::image::Max::chosen());
        // Legacy flat JSON advanced fields populate `AdvancedPrefs`.
        let legacy: Prefs = serde_json::from_str(r#"{"gpu_decoding":false,"drop_data":true,"strip":true,"max_parts":["flac_e","bogus"]}"#).unwrap();
        let o = legacy.to_options();
        assert!(!o.gpu_decoding && o.drop_data && o.strip);
        assert_eq!(
            o.max,
            crate::image::Max {
                flac_e: true,
                ..crate::image::Max::default()
            }
        );
        // Quality floors and off-states map straight to Options.
        for (v, t) in [(2, 93), (3, 85), (4, 80)] {
            let o = Prefs {
                images: v,
                ..Prefs::default()
            }
            .to_options();
            assert_eq!((o.images, o.image_target), (ImageMode::Lossy, t));
        }
        for (level, t) in [(4, 80), (1, 93)] {
            let o = Prefs {
                images_on: false,
                images: level,
                ..Prefs::default()
            }
            .to_options();
            assert_eq!((o.images, o.image_target), (ImageMode::Off, t));
        }
        let o = Prefs {
            originals: 2,
            backup_dir: r"D:\old".into(),
            gif_min_mb: NO_GIFS,
            vmaf_floor: 0,
            ..Prefs::default()
        }
        .to_options();
        assert_eq!(
            o.originals,
            Originals::BackupFolder(Some(PathBuf::from(r"D:\old")))
        );
        assert_eq!(o.gif_min_bytes, u64::MAX);
        assert_eq!(o.vmaf_floor, None);
        // Every part has a name that round-trips.
        for (name, _, _) in crate::image::Max::PARTS {
            assert_eq!(crate::image::Max::from_names(&[name]).names(), [*name]);
        }
        assert_eq!(crate::image::Max::PARTS.len(), 10);
    }

    #[test]
    fn settings_store_manages_patches_toggles_and_resets() {
        let dir = std::env::temp_dir().join(format!("mo-settings-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui-settings.json");

        let (mut store, problem) = SettingsStore::load(path.clone());
        assert!(problem.is_none());

        // Switching to libx264 drops concurrency to 1; leaving restores default concurrency.
        let mut patch = MainPrefsPatch {
            encoder_index: position(ENCODERS, &"libx264", &"av1_nvenc"),
            jobs_index: position(JOBS, &4, &4),
            quality_index: 1,
            speed_index: 0,
            originals_index: 0,
            gifs_index: 0,
            check_index: 0,
            images_index: 0,
            cpu_jobs_index: position(CPU_JOBS, &200, &0),
            pdf_index: 0,
            audio_index: 0,
            fix_ext_index: 0,
            videos: true,
            images_on: true,
            audio_on: true,
            docs: true,
            conv_wav: true,
            conv_img: true,
            conv_cbr: true,
            conv_rar: true,
        };
        assert!(store.apply_main_patch(&patch));
        assert_eq!(store.to_options().cpu_jobs, 200);
        assert_eq!(store.prefs().concurrency, 1);
        patch.encoder_index = 0;
        patch.jobs_index = position(JOBS, &1, &4);
        assert!(store.apply_main_patch(&patch));
        assert_eq!(store.prefs().concurrency, Prefs::default().concurrency);

        // Toggle a max part and change nav / language / advanced flags.
        let flac_idx = crate::image::Max::PARTS
            .iter()
            .position(|(n, _, _)| *n == "flac_e")
            .unwrap();
        assert_eq!(store.toggle_max_part(flac_idx), Some(true));
        assert_eq!(store.toggle_max_part(999), None);
        store.set_nav_compact(true);
        store.set_language(i18n::Lang::PtBr);
        store.set_advanced(false, true, true, true);
        assert!(!store.prefs().advanced.is_default());

        // Restoring main defaults keeps nav_compact, language, and advanced.
        store.restore_defaults();
        assert!(store.prefs().nav_compact);
        assert_eq!(store.prefs().language, "pt-BR");
        assert!(!store.prefs().advanced.gpu_decoding && store.prefs().advanced.strip);

        // Restoring advanced defaults leaves main prefs alone and resets advanced.
        store.restore_advanced_defaults();
        assert!(store.prefs().advanced.is_default());

        store.prefs().save(&dir.join("ui-settings.json")).unwrap();
        let (reloaded, _) = SettingsStore::load(path);
        assert_eq!(reloaded.prefs(), store.prefs());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
