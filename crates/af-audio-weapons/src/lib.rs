//! CoD-AssetForge audio transcoding, T4/T5 SoundAlias CSV generation & validation,
//! T4/T5 WeaponDef parsing/building/translation, and XAsset pool-budget auditing.

pub mod audio;
pub mod budget;
pub mod music_stems;
pub mod sound_overrides;
pub mod soundalias;
pub mod weapon_profiles;
pub mod weapondef;

pub use audio::{
    build_ffmpeg_args, parse_ffprobe_json, parse_wav_header_bytes, probe_audio_file,
    probe_wav_header, transcode_audio_batch, transcode_audio_file, AudioProbeInfo,
    AudioTranscodeJob, TranscodeOptions, TranscodeReceipt,
};
pub use budget::{
    audit_pool_budget, BudgetAuditReport, BudgetAuditRequest, BudgetStatus, EngineHardLimits,
    PoolBudgetConfig, PoolMeter, PoolProfileSpec, StockMapFootprint, WorstCaseBaseline,
    POOL_WARN_THRESHOLD_PCT, T4_HARD_WEAPON_CAP, T5_HARD_WEAPON_CAP,
};
pub use music_stems::{
    build_music_stems, parse_ogg_total_samples_bytes, read_ogg_total_samples, MusicGroupReceipt,
    MusicGroupSnippets, MusicStemInput, MusicStemReceipt, MusicStemsOptions, StemAlignMode,
};
pub use sound_overrides::{
    build_sound_overrides, SoundOverrideEntry, SoundOverrideSpec, SoundOverridesReceipt,
};
pub use soundalias::{
    generate_soundalias_csv, parse_soundalias_csv, soundalias_header, validate_soundaliases,
    T4_SOUNDALIAS_COLUMNS, T5_SOUNDALIAS_COLUMNS,
};
pub use weapon_profiles::{
    build_weapon_profiles, validate_safe_rel_asset_path, WeaponAttachModel, WeaponOverrideJson,
    WeaponProfileInput, WeaponProfileReceiptEntry, WeaponProfilesReceipt,
};
pub use weapondef::{
    build_dual_wield_pair, build_pap_variant, max_hide_tags, parse_weaponfile,
    parse_weaponfile_named, sanitize_hide_tags, serialize_weaponfile, t4_reserve_rounds,
    t5_magazine_count, translate_weapondef, PapUpgradeModifiers, WeaponBuilder,
    WeaponTemplateLibrary, T4_MAX_HIDE_TAGS, T5_MAX_HIDE_TAGS,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    use af_core::{
        AfAudioFormat, AfSoundAlias, AssetForgeConfig, BudgetProfile, PoolCounts, Severity,
        TargetGame, ToolRegistry,
    };

    fn workspace_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
    }

    #[test]
    fn test_wav_header_probe_and_fallback_without_ffprobe() {
        let wav_path = workspace_root()
            .join("tests")
            .join("fixtures")
            .join("audio")
            .join("synth_fire.wav");
        assert!(
            wav_path.is_file(),
            "missing fixture: {}",
            wav_path.display()
        );

        // Pure-Rust WAV probing works directly.
        let direct = probe_wav_header(&wav_path).expect("pure-Rust WAV probe");
        assert!(direct.sample_rate >= 8_000);
        assert!(direct.channels >= 1);
        assert!(direct.duration_secs > 0.0);
        assert_eq!(direct.bit_depth, Some(16));
        assert_eq!(direct.codec, "pcm_s16le");

        // Fallback works even when ffprobe_exe points to a nonexistent path.
        let fallback = probe_audio_file(Path::new("nonexistent_ffprobe_binary"), &wav_path)
            .expect("WAV fallback probe");
        assert_eq!(fallback, direct);

        // Corrupt/truncated WAV bytes return Err without panicking.
        assert!(parse_wav_header_bytes(b"").is_err());
        assert!(parse_wav_header_bytes(b"RIFF\x00\x00\x00\x00WAVE").is_err());
        assert!(parse_wav_header_bytes(b"NOT_A_WAV_FILE_AT_ALL").is_err());
        assert!(parse_wav_header_bytes(b"RIFF\xFF\xFF\xFF\xFFWAVEfmt \xFF\xFF\xFF\xFF").is_err());
    }

    #[test]
    fn test_ffmpeg_probe_transcode_and_batch() {
        let reg = ToolRegistry::discover(&AssetForgeConfig::default());
        let wav_path = workspace_root()
            .join("tests")
            .join("fixtures")
            .join("audio")
            .join("synth_fire.wav");
        let dir = tempdir().expect("tempdir");

        // Verify pure ffmpeg arg builder for WAV (with loudnorm + silence trim) and LMSE OGG.
        let wav_opts = TranscodeOptions {
            target_game: TargetGame::T5,
            sample_rate: 44_100,
            spatial_3d_mono: true,
            output_ogg_for_lmse: false,
            normalize_lufs: Some(-16.0),
            trim_silence: true,
        };
        let (args, sr, ch, fmt) =
            build_ffmpeg_args(&wav_path, &dir.path().join("out.wav"), &wav_opts)
                .expect("build wav args");
        assert_eq!(sr, 44_100);
        assert_eq!(ch, 1);
        assert_eq!(fmt, AfAudioFormat::Wav16Pcm);
        assert!(args.iter().any(|a| a == "pcm_s16le"));
        assert!(args
            .iter()
            .any(|a| a.contains("loudnorm=I=-16.0:TP=-1.5:LRA=11")
                && a.contains("silenceremove")));

        let ogg_opts = TranscodeOptions::for_lmse_music();
        let (ogg_args, osr, och, ofmt) =
            build_ffmpeg_args(&wav_path, &dir.path().join("out.ogg"), &ogg_opts)
                .expect("build ogg args");
        assert_eq!(osr, 48_000);
        assert_eq!(och, 2);
        assert_eq!(ofmt, AfAudioFormat::OggVorbis);
        assert!(ogg_args.iter().any(|a| a == "libvorbis"));

        // Run real ffprobe & ffmpeg transcode when tools are present on the machine.
        if let Ok(ffprobe) = reg.require_ffprobe() {
            let probed = probe_audio_file(ffprobe, &wav_path).expect("ffprobe synth_fire.wav");
            let rust_probed = probe_wav_header(&wav_path).expect("wav probe");
            assert_eq!(probed.sample_rate, rust_probed.sample_rate);
            assert_eq!(probed.channels, rust_probed.channels);
            assert!((probed.duration_secs - rust_probed.duration_secs).abs() < 0.05);
        }

        if let Ok(ffmpeg) = reg.require_ffmpeg() {
            let out_wav = dir.path().join("t5_fire_mono.wav");
            let out_ogg = dir.path().join("lmse_fire.ogg");
            let jobs = vec![
                AudioTranscodeJob {
                    input: wav_path.clone(),
                    output: out_wav.clone(),
                    options: TranscodeOptions {
                        target_game: TargetGame::T5,
                        sample_rate: 44_100,
                        spatial_3d_mono: true,
                        output_ogg_for_lmse: false,
                        normalize_lufs: Some(-16.0),
                        trim_silence: false,
                    },
                },
                AudioTranscodeJob {
                    input: wav_path.clone(),
                    output: out_ogg.clone(),
                    options: TranscodeOptions {
                        target_game: TargetGame::T5,
                        sample_rate: 48_000,
                        spatial_3d_mono: false,
                        output_ogg_for_lmse: true,
                        normalize_lufs: None,
                        trim_silence: false,
                    },
                },
            ];

            let receipts = transcode_audio_batch(ffmpeg, &jobs).expect("batch transcode");
            assert_eq!(receipts.len(), 2);
            assert_eq!(receipts[0].format, AfAudioFormat::Wav16Pcm);
            assert_eq!(receipts[0].channels, 1);
            assert_eq!(receipts[0].sample_rate, 44_100);
            assert!(receipts[0].output_bytes > 44);
            let out_info = probe_wav_header(&out_wav).expect("probe transcoded wav");
            assert_eq!(out_info.sample_rate, 44_100);
            assert_eq!(out_info.channels, 1);
            assert_eq!(out_info.codec, "pcm_s16le");

            assert_eq!(receipts[1].format, AfAudioFormat::OggVorbis);
            assert_eq!(receipts[1].channels, 2);
            assert_eq!(receipts[1].sample_rate, 48_000);
            assert!(receipts[1].output_bytes > 64);
            let ogg_bytes = std::fs::read(&out_ogg).expect("read ogg");
            assert!(ogg_bytes.starts_with(b"OggS"));

            // T4 rejects LMSE OGG output.
            let bad_t4 = TranscodeOptions {
                target_game: TargetGame::T4,
                output_ogg_for_lmse: true,
                ..Default::default()
            };
            assert!(transcode_audio_file(
                ffmpeg,
                &wav_path,
                &dir.path().join("bad.ogg"),
                &bad_t4
            )
            .is_err());
        }
    }

    #[test]
    fn test_soundalias_t5_63col_and_t4_44col_roundtrip_and_validation() {
        assert_eq!(T5_SOUNDALIAS_COLUMNS.len(), 63);
        assert_eq!(T4_SOUNDALIAS_COLUMNS.len(), 44);

        let t5_aliases = vec![
            AfSoundAlias {
                name: "wpn_ak47_fire_plr".into(),
                file_spec: "weapons/ak47/fire_plr.wav".into(),
                vol_min: 0.9,
                vol_max: 0.95,
                pitch_min: 0.98,
                pitch_max: 1.02,
                dist_min: 100.0,
                dist_max: 2400.0,
                channel: "grp_wpn_lfe".into(),
                bus: "wpn_plr".into(),
                looping: false,
                secondary_alias: Some("wpn_ak47_fire_mech".into()),
                subtitle: Some("AK-47 Fire, Loud".into()),
                target: TargetGame::T5,
            },
            AfSoundAlias {
                name: "mus_ee_song".into(),
                file_spec: "music/ee_track.ogg".into(),
                vol_min: 0.8,
                vol_max: 0.8,
                pitch_min: 1.0,
                pitch_max: 1.0,
                dist_min: 0.0,
                dist_max: 0.0,
                channel: "auto".into(),
                bus: "music".into(),
                looping: true,
                secondary_alias: None,
                subtitle: None,
                target: TargetGame::T5,
            },
        ];

        let csv_t5 = generate_soundalias_csv(&t5_aliases, TargetGame::T5).expect("gen t5 csv");
        let lines_t5: Vec<&str> = csv_t5.lines().collect();
        assert_eq!(lines_t5.len(), 3);
        assert_eq!(lines_t5[0].split(',').count(), 63);
        let parsed_t5 = parse_soundalias_csv(&csv_t5, TargetGame::T5).expect("parse t5 csv");
        assert_eq!(parsed_t5, t5_aliases);

        let t4_aliases = vec![AfSoundAlias {
            name: "weap_thompson_fire".into(),
            file_spec: "weapons/thompson/fire.wav".into(),
            vol_min: 0.85,
            vol_max: 0.95,
            pitch_min: 0.97,
            pitch_max: 1.03,
            dist_min: 120.0,
            dist_max: 2200.0,
            channel: "weapon".into(),
            bus: "wpn_plr".into(),
            looping: false,
            secondary_alias: None,
            subtitle: Some("Thompson Fire".into()),
            target: TargetGame::T4,
        }];
        let csv_t4 = generate_soundalias_csv(&t4_aliases, TargetGame::T4).expect("gen t4 csv");
        let lines_t4: Vec<&str> = csv_t4.lines().collect();
        assert_eq!(lines_t4.len(), 2);
        assert_eq!(lines_t4[0].split(',').count(), 44);
        assert_eq!(lines_t4[1].split(',').count(), 44);
        let parsed_t4 = parse_soundalias_csv(&csv_t4, TargetGame::T4).expect("parse t4 csv");
        assert_eq!(parsed_t4, t4_aliases);

        // Validation catches exact duplicates, bad ranges, and invalid T4 OGG streaming.
        let bad_aliases = vec![
            AfSoundAlias {
                name: "dup_sound".into(),
                file_spec: "sfx/a.wav".into(),
                vol_min: 0.9,
                vol_max: 0.5, // inverted
                pitch_min: 1.2,
                pitch_max: 0.8, // inverted
                dist_min: 500.0,
                dist_max: 100.0, // inverted
                ..Default::default()
            },
            AfSoundAlias {
                name: "dup_sound".into(),
                file_spec: "sfx/a.wav".into(),
                target: TargetGame::T4,
                ..Default::default()
            },
            AfSoundAlias {
                name: "t4_ogg_bad".into(),
                file_spec: "music/track.ogg".into(),
                target: TargetGame::T4,
                ..Default::default()
            },
        ];
        let diags = validate_soundaliases(&bad_aliases);
        assert!(diags.iter().any(|d| d.code == "SA_DUPLICATE_ALIAS"));
        assert!(diags.iter().any(|d| d.code == "SA_INVALID_VOLUME_RANGE"));
        assert!(diags.iter().any(|d| d.code == "SA_INVALID_PITCH_RANGE"));
        assert!(diags.iter().any(|d| d.code == "SA_INVALID_DISTANCE_RANGE"));
        assert!(diags.iter().any(|d| d.code == "SA_INVALID_STREAM_FORMAT"));

        // Malformed CSVs never panic.
        assert!(parse_soundalias_csv("", TargetGame::T5).is_err());
        assert!(parse_soundalias_csv("col1,col2\na,b", TargetGame::T5).is_err());
        assert!(parse_soundalias_csv("name,file\n\"unclosed,foo.wav", TargetGame::T5).is_err());
        assert!(
            parse_soundalias_csv("name,file,loop\nfoo,a.wav,bogus_loop", TargetGame::T5).is_err()
        );
        assert!(
            parse_soundalias_csv("name,file,type\nfoo,a.wav,bogus_type", TargetGame::T5).is_err()
        );
    }

    #[test]
    fn test_weapondef_parse_serialize_builder_dual_wield_pap_and_translation() {
        // Verify T5 magazine-count math: max(1, round(reserve / clip_size)).
        assert_eq!(t5_magazine_count(240, 30), 8);
        assert_eq!(t5_magazine_count(10, 30), 1);
        assert_eq!(t5_magazine_count(45, 30), 2);
        assert_eq!(t5_magazine_count(100, 0), 1);

        // Build T5 assault rifle from preset template.
        let (ar, diags) = WeaponBuilder::from_template(TargetGame::T5, "assault_rifle")
            .expect("t5 ar template")
            .name("cw_ak47_zm")
            .display_name("AK-47")
            .view_model("viewmodel_cw_ak47")
            .world_model("worldmodel_cw_ak47")
            .clip_size(30)
            .reserve_ammo(240, 180)
            .hide_tags((0..12).map(|i| format!("tag_extra_{i}")))
            .anim("idleAnim", "vm_cw_ak47_idle")
            .anim("fireAnim", "vm_cw_ak47_fire")
            .anim("dtp_in", "vm_cw_ak47_dtp_in")
            .sound("fireSoundPlayer", "wpn_cw_ak47_fire_plr")
            .build()
            .expect("build ar");
        assert!(diags.is_empty());
        assert_eq!(ar.max_ammo, 8);
        assert_eq!(ar.start_ammo, 6);
        assert_eq!(ar.hide_tags.len(), 12);

        // Serialize and round-trip parse.
        let serialized = serialize_weaponfile(&ar).expect("serialize");
        assert!(serialized.starts_with("WEAPONFILE\\"));
        let reparsed =
            parse_weaponfile_named(&ar.name, &serialized, TargetGame::T5).expect("reparse");
        assert_eq!(reparsed.display_name, ar.display_name);
        assert_eq!(reparsed.view_model, ar.view_model);
        assert_eq!(reparsed.world_model, ar.world_model);
        assert_eq!(reparsed.clip_size, 30);
        assert_eq!(reparsed.max_ammo, 8);
        assert_eq!(reparsed.start_ammo, 6);
        assert_eq!(reparsed.hide_tags, ar.hide_tags);
        assert_eq!(reparsed.anims, ar.anims);
        assert_eq!(reparsed.sounds, ar.sounds);

        // Dual-wield RH/LH pair generation.
        let (pistol, _) = WeaponBuilder::from_template(TargetGame::T5, "pistol")
            .expect("pistol template")
            .name("cw_m1911_dw_zm")
            .display_name("M1911")
            .view_model("viewmodel_cw_m1911_rh")
            .world_model("worldmodel_cw_m1911")
            .anim("idleAnim", "vm_m1911_idle")
            .anim("fireAnim", "vm_m1911_fire")
            .build()
            .expect("build pistol");
        let (rh, lh) = build_dual_wield_pair(
            &pistol,
            "cw_m1911_dw_lh_zm",
            Some("viewmodel_cw_m1911_lh"),
            None,
        )
        .expect("dual wield pair");
        assert!(rh.is_dual_wield);
        assert!(lh.is_dual_wield);
        assert_eq!(
            rh.extra_fields.get("DualWieldWeapon").map(String::as_str),
            Some("cw_m1911_dw_lh_zm")
        );
        assert_eq!(
            lh.extra_fields.get("DualWieldWeapon").map(String::as_str),
            Some("")
        );
        assert_eq!(lh.anims.get("idleAnim").map(String::as_str), Some(""));

        // Pack-a-Punch upgraded variant.
        let pap = build_pap_variant(&ar, Some("cw_ak47_upgraded_zm"), Some("Rasputin"), None)
            .expect("pap variant");
        assert!(pap.is_pap_variant);
        assert_eq!(pap.name, "cw_ak47_upgraded_zm");
        assert_eq!(pap.display_name, "Rasputin");
        assert_eq!(pap.damage, ar.damage * 2);
        assert_eq!(pap.clip_size, 45);
        assert!(pap.fire_time_ms < ar.fire_time_ms);
        assert_eq!(
            pap.sounds.get("fireSoundPlayer").map(String::as_str),
            Some("wpn_pap_fire_plr")
        );

        // Melee right-hand holdability.
        let (melee, _) = WeaponBuilder::from_template(TargetGame::T5, "melee_right_hand")
            .expect("melee template")
            .name("cw_katana_zm")
            .as_melee_right_hand()
            .build()
            .expect("build melee");
        assert_eq!(
            melee.extra_fields.get("weaponType").map(String::as_str),
            Some("bullet")
        );
        assert_eq!(
            melee.extra_fields.get("aimDownSight").map(String::as_str),
            Some("0")
        );

        // T5 -> T4 translation: truncates hideTags to <= 8, converts mags to rounds, drops T5-only anims.
        let (t4_ar, t4_diags) = translate_weapondef(&ar, TargetGame::T4).expect("t5 -> t4");
        assert_eq!(t4_ar.target, TargetGame::T4);
        assert_eq!(t4_ar.hide_tags.len(), T4_MAX_HIDE_TAGS);
        assert_eq!(t4_ar.max_ammo, 240);
        assert_eq!(t4_ar.start_ammo, 180);
        assert!(t4_ar.anims.contains_key("idleAnim"));
        assert!(!t4_ar.anims.contains_key("dtp_in"));
        assert!(t4_diags.iter().any(|d| d.code == "WPN_HIDE_TAGS_TRUNCATED"));
        assert!(t4_diags.iter().any(|d| d.code == "WPN_ANIM_SLOT_DROPPED"));

        // T4 -> T5 translation back converts rounds to mags.
        let (t5_back, _) = translate_weapondef(&t4_ar, TargetGame::T5).expect("t4 -> t5");
        assert_eq!(t5_back.target, TargetGame::T5);
        assert_eq!(t5_back.max_ammo, 8);
        assert_eq!(t5_back.start_ammo, 6);

        // Malformed WEAPONFILE never panics.
        assert!(parse_weaponfile("", TargetGame::T5).is_err());
        assert!(parse_weaponfile("NOT_WEAPONFILE\\a\\b", TargetGame::T5).is_err());
        assert!(parse_weaponfile("WEAPONFILE\\orphan_key", TargetGame::T5).is_err());
        assert!(parse_weaponfile("WEAPONFILE\\damage\\not_a_number", TargetGame::T5).is_err());
    }

    #[test]
    fn test_pool_budget_auditor_pass_warn_fail_and_hard_caps() {
        let cfg = PoolBudgetConfig::load_default().expect("load pool_ceilings.json");

        // 1. Ascension (zombie_cosmodrome) material headroom under LinkerMod-SE (4096 - 2450 = 1646).
        let pass_req = BudgetAuditRequest {
            profile: BudgetProfile::T5LinkerModSe,
            stock_map: Some("zombie_cosmodrome".into()),
            mod_counts: PoolCounts {
                weapon: 40,
                material: 400,
                image: 600,
                xmodel: 120,
                xanim: 500,
                sound_alias: 10,
                rawfile: 50,
                fx: 20,
            },
            max_model_bones: 96,
            max_dobj_bones: Some(140),
        };
        let pass_rep = audit_pool_budget(&cfg, &pass_req);
        assert_eq!(pass_rep.overall_status, BudgetStatus::Pass);
        assert!(pass_rep.passed);
        let mat_meter = pass_rep.meter("material").expect("material meter");
        assert_eq!(mat_meter.stock_used, 2450);
        assert_eq!(mat_meter.ceiling, 4096);
        assert_eq!(mat_meter.total, 2850);
        assert_eq!(mat_meter.headroom, 1246); // 1646 free - 400 mod = 1246

        // 2. Warn when approaching ceiling (>= 85% utilization).
        let warn_req = BudgetAuditRequest {
            profile: BudgetProfile::T5LinkerModSe,
            stock_map: Some("Ascension".into()), // display_name lookup
            mod_counts: PoolCounts {
                material: 1200, // 2450 + 1200 = 3650 / 4096 = 89.1% -> Warn
                ..Default::default()
            },
            max_model_bones: 100,
            max_dobj_bones: None,
        };
        let warn_rep = audit_pool_budget(&cfg, &warn_req);
        assert_eq!(warn_rep.overall_status, BudgetStatus::Warn);
        assert!(warn_rep.passed);
        assert_eq!(
            warn_rep.meter("material").expect("mat").status,
            BudgetStatus::Warn
        );

        // 3. Hard failure on T5 weapon > 254 (worst-case stock map 115 + 140 = 255 > 254).
        let fail_wpn_req = BudgetAuditRequest {
            profile: BudgetProfile::T5LinkerModSe,
            stock_map: None, // worst-case baseline -> 115 weapons
            mod_counts: PoolCounts {
                weapon: 140,
                ..Default::default()
            },
            max_model_bones: 80,
            max_dobj_bones: None,
        };
        let fail_wpn_rep = audit_pool_budget(&cfg, &fail_wpn_req);
        assert_eq!(fail_wpn_rep.overall_status, BudgetStatus::Fail);
        assert!(!fail_wpn_rep.passed);
        let wpn_meter = fail_wpn_rep.meter("weapon").expect("weapon meter");
        assert_eq!(wpn_meter.stock_used, 115);
        assert_eq!(wpn_meter.total, 255);
        assert_eq!(wpn_meter.headroom, -1);
        assert_eq!(wpn_meter.status, BudgetStatus::Fail);
        assert!(fail_wpn_rep.into_result().is_err());

        // 4. Hard failure on T4 weapon > 128 (76 + 53 = 129 > 128).
        let fail_t4_req = BudgetAuditRequest {
            profile: BudgetProfile::T4Stock,
            stock_map: None,
            mod_counts: PoolCounts {
                weapon: 53,
                ..Default::default()
            },
            max_model_bones: 64,
            max_dobj_bones: None,
        };
        let fail_t4_rep = audit_pool_budget(&cfg, &fail_t4_req);
        assert_eq!(fail_t4_rep.overall_status, BudgetStatus::Fail);
        assert!(!fail_t4_rep.passed);

        // 5. Hard failure on max_model_bones > 128.
        let fail_bones_req = BudgetAuditRequest {
            profile: BudgetProfile::T5LinkerModSe,
            stock_map: None,
            mod_counts: PoolCounts::default(),
            max_model_bones: 129,
            max_dobj_bones: None,
        };
        let fail_bones_rep = audit_pool_budget(&cfg, &fail_bones_req);
        assert_eq!(fail_bones_rep.overall_status, BudgetStatus::Fail);
        assert!(!fail_bones_rep.passed);
        assert!(fail_bones_rep
            .diagnostics
            .iter()
            .any(|d| d.code == "BUDGET_BONE_LIMIT_EXCEEDED" && d.severity == Severity::Error));
        assert!(fail_bones_rep.into_result().is_err());

        // 6. Hard failure on max_dobj_bones > 160 and warning on unknown stock_map fallback.
        let fail_dobj_req = BudgetAuditRequest {
            profile: BudgetProfile::T5LinkerModSe,
            stock_map: Some("nonexistent_map_xyz".into()),
            mod_counts: PoolCounts::default(),
            max_model_bones: 90,
            max_dobj_bones: Some(161),
        };
        let fail_dobj_rep = audit_pool_budget(&cfg, &fail_dobj_req);
        assert_eq!(fail_dobj_rep.baseline_map, "worst_case");
        assert_eq!(fail_dobj_rep.overall_status, BudgetStatus::Fail);
        assert!(!fail_dobj_rep.passed);
        assert!(fail_dobj_rep
            .diagnostics
            .iter()
            .any(|d| d.code == "BUDGET_UNKNOWN_MAP" && d.severity == Severity::Warning));
        assert!(fail_dobj_rep
            .diagnostics
            .iter()
            .any(|d| d.code == "BUDGET_DOBJ_BONE_LIMIT_EXCEEDED" && d.severity == Severity::Error));
    }

    #[test]
    fn test_wav_odd_chunk_padding_and_ffprobe_json_parsing() {
        // Construct a valid WAV with an odd-sized JUNK chunk (3 bytes -> padded to 4) + IEEE float fmt + data.
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&0u32.to_le_bytes()); // chunk size placeholder
        wav.extend_from_slice(b"WAVE");
        // Odd-sized JUNK chunk
        wav.extend_from_slice(b"JUNK");
        wav.extend_from_slice(&3u32.to_le_bytes());
        wav.extend_from_slice(&[1, 2, 3, 0]); // 3 payload + 1 pad byte
        // fmt chunk: IEEE float (3), 2ch, 48000Hz, 32-bit
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&3u16.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&(48_000u32 * 8).to_le_bytes());
        wav.extend_from_slice(&8u16.to_le_bytes());
        wav.extend_from_slice(&32u16.to_le_bytes());
        // data chunk: 48000 frames * 8 bytes = 1.0 sec (use 4800 bytes = 0.0125s)
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&4800u32.to_le_bytes());
        wav.resize(wav.len() + 4800, 0);

        let info = parse_wav_header_bytes(&wav).expect("parse synthetic wav");
        assert_eq!(info.sample_rate, 48_000);
        assert_eq!(info.channels, 2);
        assert_eq!(info.codec, "pcm_f32le");
        assert_eq!(info.bit_depth, Some(32));
        assert!((info.duration_secs - 0.0125).abs() < 1e-6);

        let ffprobe_json = br#"{
            "streams": [{
                "codec_name": "vorbis",
                "sample_rate": "48000",
                "channels": 2,
                "bits_per_sample": 0
            }],
            "format": {
                "duration": "12.500"
            }
        }"#;
        let parsed = parse_ffprobe_json(ffprobe_json).expect("parse ffprobe json");
        assert_eq!(parsed.sample_rate, 48_000);
        assert_eq!(parsed.channels, 2);
        assert_eq!(parsed.codec, "vorbis");
        assert_eq!(parsed.bit_depth, None);
        assert!((parsed.duration_secs - 12.5).abs() < 1e-6);
    }

    #[test]
    fn test_soundalias_comments_bom_and_edge_diagnostics() {
        let csv_with_bom = format!(
            "\u{FEFF}# Comment line\n{}\nwpn_test,sfx/test.wav,,,wpn_test,auto,0.8,0.9,1,100,2000,2000,default,default,,,0,none,0,none,1,1,1,50,90,0,1,3d,loaded,looping,,1,0,0.5,,,0,0,0,0,0.5,0,no,no,none,0,0,\"Hello, \"\"World\"\"\",no,no,no,,,,yes,no,0,0,pcm,yes,no,wpn_plr,\n",
            soundalias_header(TargetGame::T5)
        );
        let parsed = parse_soundalias_csv(&csv_with_bom, TargetGame::T5).expect("parse with bom");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].subtitle.as_deref(), Some("Hello, \"World\""));
        assert!(parsed[0].looping);

        let diags = validate_soundaliases(&parsed);
        assert!(diags.iter().any(|d| d.code == "SA_SELF_SECONDARY"));
        assert!(diags.iter().any(|d| d.code == "SA_LOOP_SECONDARY"));
    }

    fn write_synth_pcm16_wav(
        path: &Path,
        sample_rate: u32,
        channels: u16,
        duration_sec: f64,
        freq_hz: f64,
        amplitude: f64,
    ) {
        let frames = (sample_rate as f64 * duration_sec).round() as usize;
        let bytes_per_frame = (channels as usize) * 2;
        let data_bytes = (frames * bytes_per_frame) as u32;
        let riff_size = data_bytes + 36;

        let mut buf = Vec::with_capacity(44 + data_bytes as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&(sample_rate * bytes_per_frame as u32).to_le_bytes());
        buf.extend_from_slice(&(bytes_per_frame as u16).to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());

        for i in 0..frames {
            let t = i as f64 / sample_rate as f64;
            let sample = ((2.0 * std::f64::consts::PI * freq_hz * t).sin() * amplitude)
                .clamp(-1.0, 1.0);
            let q = (sample * i16::MAX as f64).round() as i16;
            for _ in 0..channels {
                buf.extend_from_slice(&q.to_le_bytes());
            }
        }
        std::fs::write(path, &buf).expect("write synth wav");
    }

    #[test]
    fn test_ogg_page_scanner_edge_cases() {
        assert!(parse_ogg_total_samples_bytes(b"").is_err());
        assert!(parse_ogg_total_samples_bytes(b"NOT_OGG_BYTES_AT_ALL_0123456789").is_err());

        // Construct two valid synthetic OggS pages: page 1 with granule = -1 (u64::MAX),
        // page 2 with granule = 48_000.
        let mut ogg = Vec::new();
        // Page 1
        ogg.extend_from_slice(b"OggS");
        ogg.push(0); // version
        ogg.push(2); // BOS
        ogg.extend_from_slice(&u64::MAX.to_le_bytes()); // -1 granule
        ogg.extend_from_slice(&1u32.to_le_bytes()); // serial
        ogg.extend_from_slice(&0u32.to_le_bytes()); // seq
        ogg.extend_from_slice(&0u32.to_le_bytes()); // crc
        ogg.push(1); // 1 segment
        ogg.push(4); // 4 bytes payload
        ogg.extend_from_slice(b"head");
        // Page 2
        ogg.extend_from_slice(b"OggS");
        ogg.push(0);
        ogg.push(4); // EOS
        ogg.extend_from_slice(&48_000u64.to_le_bytes());
        ogg.extend_from_slice(&1u32.to_le_bytes());
        ogg.extend_from_slice(&1u32.to_le_bytes());
        ogg.extend_from_slice(&0u32.to_le_bytes());
        ogg.push(2); // 2 segments
        ogg.push(3);
        ogg.push(5);
        ogg.extend_from_slice(b"12345678");

        assert_eq!(parse_ogg_total_samples_bytes(&ogg).expect("parse ogg"), 48_000);

        // Truncated payload fails cleanly without panic.
        ogg.pop();
        assert!(parse_ogg_total_samples_bytes(&ogg).is_err());
    }

    #[test]
    fn test_build_music_stems_four_mismatched_wavs_zero_drift_and_true_peak() {
        let reg = ToolRegistry::discover(&AssetForgeConfig::default());
        let Ok(ffmpeg) = reg.require_ffmpeg() else {
            return;
        };
        let ffprobe = reg.require_ffprobe().unwrap_or_else(|_| Path::new(""));
        let dir = tempdir().expect("tempdir");

        // Four synthetic stems with intentionally different lengths, sample rates, and channels,
        // including hot full-scale levels to exercise loudness norm + true-peak limiting.
        let s0 = dir.path().join("stem_ambient.wav");
        let s1 = dir.path().join("stem_tension.wav");
        let s2 = dir.path().join("stem_combat.wav");
        let s3 = dir.path().join("stem_boss.wav");
        write_synth_pcm16_wav(&s0, 22_050, 1, 0.45, 220.0, 0.99);
        write_synth_pcm16_wav(&s1, 44_100, 2, 0.72, 330.0, 0.98);
        write_synth_pcm16_wav(&s2, 48_000, 2, 0.58, 440.0, 0.99);
        write_synth_pcm16_wav(&s3, 32_000, 1, 0.85, 550.0, 0.99);

        let out_pad = dir.path().join("out_pad");
        let opts_pad = MusicStemsOptions {
            group_id: "zm_boss_suite".to_string(),
            stems: vec![
                MusicStemInput {
                    name: "ambient".into(),
                    input_path: s0.clone(),
                    gain_db: 0.0,
                },
                MusicStemInput {
                    name: "tension".into(),
                    input_path: s1.clone(),
                    gain_db: -1.5,
                },
                MusicStemInput {
                    name: "combat".into(),
                    input_path: s2.clone(),
                    gain_db: 1.0,
                },
                MusicStemInput {
                    name: "boss".into(),
                    input_path: s3.clone(),
                    gain_db: 2.0,
                },
            ],
            out_dir: out_pad.clone(),
            align_mode: StemAlignMode::PadToLongest,
            ..Default::default()
        };

        let receipt = build_music_stems(ffmpeg, ffprobe, &opts_pad).expect("build_music_stems pad");
        assert!(receipt.zero_sample_drift);
        assert_eq!(receipt.max_drift_samples, 0);
        assert_eq!(receipt.sample_rate, 48_000);
        assert_eq!(receipt.channels, 2);
        assert_eq!(receipt.stems.len(), 4);
        assert!(receipt.frame_count >= 40_000); // ~0.85s @ 48 kHz = 40,800 samples

        // Every encoded .ogg must have exact identical OggS sample count and peak <= -0.95 dBTP.
        for stem in &receipt.stems {
            let ogg_path = out_pad.join(format!("{}.ogg", stem.name));
            assert!(ogg_path.is_file());
            let exact_samples = read_ogg_total_samples(&ogg_path).expect("read_ogg_total_samples");
            assert_eq!(exact_samples, receipt.frame_count);
            assert_eq!(stem.frame_count, receipt.frame_count);
            assert!(
                stem.peak_db <= -0.95,
                "stem '{}' peak_db {} exceeded -0.95 dBTP ceiling",
                stem.name,
                stem.peak_db
            );
            assert!(stem.bytes > 64);
        }

        // Manifest & snippets check.
        let manifest_path = out_pad.join("music_group.json");
        assert!(manifest_path.is_file());
        let manifest_val: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).expect("read manifest"))
                .expect("parse manifest");
        assert_eq!(manifest_val["zeroSampleDrift"], true);
        assert_eq!(manifest_val["maxDriftSamples"], 0);
        assert!(receipt
            .snippets
            .gsc_create_group
            .contains("SE_AudioMusicCreateGroup(\"zm_boss_suite\", array("));
        assert!(receipt
            .snippets
            .gsc_create_group
            .contains("\"audio/music/ambient.ogg\""));
        assert_eq!(
            receipt.snippets.gsc_crossfade_example,
            "SE_AudioMusicCrossfade(\"zm_boss_suite\", 0, 1, 1500);"
        );

        // TrimToShortest mode produces shorter exact-aligned group (~0.45s @ 48 kHz).
        let out_trim = dir.path().join("out_trim");
        let opts_trim = MusicStemsOptions {
            out_dir: out_trim,
            align_mode: StemAlignMode::TrimToShortest,
            ..opts_pad.clone()
        };
        let trim_receipt =
            build_music_stems(ffmpeg, ffprobe, &opts_trim).expect("build_music_stems trim");
        assert!(trim_receipt.zero_sample_drift);
        assert_eq!(trim_receipt.max_drift_samples, 0);
        assert!(trim_receipt.frame_count < receipt.frame_count);

        // Validation rejects < 2 stems and duplicate stem names.
        let mut too_few = opts_pad.clone();
        too_few.stems.truncate(1);
        assert!(build_music_stems(ffmpeg, ffprobe, &too_few).is_err());

        let mut dup_names = opts_pad;
        dup_names.stems[1].name = "ambient".into();
        assert!(build_music_stems(ffmpeg, ffprobe, &dup_names).is_err());
    }

    #[test]
    fn test_build_sound_overrides_transcode_manifest_and_validation() {
        let reg = ToolRegistry::discover(&AssetForgeConfig::default());
        let Ok(ffmpeg) = reg.require_ffmpeg() else {
            return;
        };
        let ffprobe = reg.require_ffprobe().unwrap_or_else(|_| Path::new(""));
        let wav_path = workspace_root()
            .join("tests")
            .join("fixtures")
            .join("audio")
            .join("synth_fire.wav");
        let dir = tempdir().expect("tempdir");

        let specs = vec![
            SoundOverrideSpec {
                alias: "wpn_custom_fire_plr".into(),
                source_audio: wav_path.clone(),
                output_rel_path: None, // defaults to audio/wpn_custom_fire_plr.ogg
                volume: 0.95,
                pitch_min: 0.97,
                pitch_max: 1.03,
                is_3d: true,
                min_dist: 120.0,
                max_dist: 2400.0,
                ..Default::default()
            },
            SoundOverrideSpec {
                alias: "ui_custom_perk_jingle".into(),
                source_audio: wav_path.clone(),
                output_rel_path: Some("audio/ui/perk_jingle.ogg".into()),
                volume: 0.85,
                pitch_min: 1.0,
                pitch_max: 1.0,
                is_3d: false,
                min_dist: 0.0,
                max_dist: 0.0,
                ..Default::default()
            },
        ];

        let receipt = build_sound_overrides(ffmpeg, ffprobe, dir.path(), &specs)
            .expect("build_sound_overrides");
        assert_eq!(receipt.count, 2);
        assert_eq!(receipt.sample_rate, 48_000);
        assert_eq!(receipt.entries[0].rel_path, "audio/wpn_custom_fire_plr.ogg");
        assert_eq!(receipt.entries[0].channels, 1);
        assert_eq!(receipt.entries[1].rel_path, "audio/ui/perk_jingle.ogg");
        assert_eq!(receipt.entries[1].channels, 2);

        for entry in &receipt.entries {
            let file_path = dir.path().join(&entry.rel_path);
            assert!(file_path.is_file());
            let ogg_samples = read_ogg_total_samples(&file_path).expect("ogg samples");
            assert!(ogg_samples > 0);
            if let Ok(probed) = probe_audio_file(ffprobe, &file_path) {
                assert_eq!(probed.sample_rate, 48_000);
                assert_eq!(probed.channels, entry.channels);
            }
        }

        let manifest_path = dir.path().join("se_sound_overrides.json");
        assert!(manifest_path.is_file());
        let manifest_val: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).expect("read manifest"))
                .expect("parse manifest");
        assert_eq!(manifest_val["sampleRate"], 48_000);
        assert_eq!(manifest_val["count"], 2);
        assert!(receipt.gsc_snippet.contains(
            "SE_OverrideSoundAlias(\"wpn_custom_fire_plr\", \"audio/wpn_custom_fire_plr.ogg\", 0.950, 0.970, 1.030, true, 120.0, 2400.0);"
        ));
        assert!(receipt.gscpp_snippet.contains(
            "SE_OverrideSoundAlias(\"ui_custom_perk_jingle\", \"audio/ui/perk_jingle.ogg\", 0.850, 1.000, 1.000, false, 0.0, 0.0);"
        ));

        // Reject traversal path and duplicate aliases.
        let bad_traversal = vec![SoundOverrideSpec {
            alias: "bad_alias".into(),
            source_audio: wav_path.clone(),
            output_rel_path: Some("../escape.ogg".into()),
            ..Default::default()
        }];
        assert!(build_sound_overrides(ffmpeg, ffprobe, dir.path(), &bad_traversal).is_err());

        let bad_dup = vec![
            SoundOverrideSpec {
                alias: "dup_alias".into(),
                source_audio: wav_path.clone(),
                ..Default::default()
            },
            SoundOverrideSpec {
                alias: "DUP_ALIAS".into(),
                source_audio: wav_path,
                ..Default::default()
            },
        ];
        assert!(build_sound_overrides(ffmpeg, ffprobe, dir.path(), &bad_dup).is_err());
    }

    #[test]
    fn test_build_weapon_profiles_json_and_weaponfile_import_and_validation() {
        let dir = tempdir().expect("tempdir");

        // Write a realistic T5 WEAPONFILE\ fixture to test automatic field import.
        let wf_path = dir.path().join("cw_ak47_zm");
        let wf_text = concat!(
            "WEAPONFILE\\displayName\\AK-47 Custom\\damage\\165\\minDamage\\110",
            "\\fireTime\\0.100\\reloadTime\\2.15\\adsTransInTime\\0.22",
            "\\clipSize\\30\\maxAmmo\\8",
            "\\hideTags\\tag_scope\ntag_silencer",
            "\\fireSoundPlayer\\wpn_cw_ak47_fire_plr\\reloadSoundPlayer\\wpn_cw_ak47_reload_plr"
        );
        std::fs::write(&wf_path, wf_text).expect("write weaponfile");

        // 1. Simplified JSON input (testing camelCase aliases & full LinkerMod-SE v2.1.1 field set).
        let json_input_str = r#"{
            "profileId": "cw_ak47_pap",
            "baseWeapon": "ak47_zm",
            "displayName": "Rasputin Mk.II",
            "damageScale": 2.25,
            "damage": 350,
            "minDamage": 200,
            "fireRateScale": 1.15,
            "fireTimeMs": 85,
            "reloadScale": 0.75,
            "reloadTimeMs": 1600,
            "adsTimeMs": 180,
            "clipSizeScale": 1.5,
            "clipSize": 45,
            "maxAmmoScale": 1.5,
            "maxAmmo": 12,
            "spreadScale": 0.7,
            "recoilScale": 0.8,
            "moveSpeedScale": 1.05,
            "camoPath": "textures/camos/dark_aether.dds",
            "fireSoundPath": "audio/weapons/ak47_pap_fire.ogg",
            "reloadSoundPath": "audio/weapons/ak47_pap_reload.ogg",
            "fireSoundAlias": "wpn_ak47_pap_fire",
            "reloadSoundAlias": "wpn_ak47_pap_reload",
            "hideTags": ["tag_ironsights", "tag_rail"],
            "attachModels": [
                { "tag": "tag_sight_on", "model": "attach_t9_reflex" }
            ],
            "recoilSpray": [[0.15, 0.90], [-0.20, 1.10], [0.25, 1.25]]
        }"#;
        let input_from_json: WeaponProfileInput =
            serde_json::from_str(json_input_str).expect("deserialize simplified profile json");

        // 2. WEAPONFILE\ import input with a single explicit override (damage_scale).
        let input_from_wf = WeaponProfileInput {
            profile_id: "cw_ak47_base".into(),
            base_weapon: Some("ak47_zm".into()),
            weaponfile_path: Some(wf_path),
            weaponfile_target: Some(TargetGame::T5),
            damage_scale: Some(1.2),
            ..Default::default()
        };

        let receipt = build_weapon_profiles(dir.path(), &[input_from_json, input_from_wf])
            .expect("build_weapon_profiles");
        assert_eq!(receipt.count, 2);

        // Verify individual LinkerMod-SE v2.1.1 JSON override file has exact camelCase keys.
        let pap_json_path = dir.path().join("weapons").join("cw_ak47_pap.json");
        assert!(pap_json_path.is_file());
        let pap_val: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&pap_json_path).expect("read pap json"))
                .expect("parse pap json");
        let pap_obj = pap_val.as_object().expect("json object");
        for expected_key in [
            "displayName",
            "damageScale",
            "damage",
            "minDamage",
            "fireRateScale",
            "fireTimeMs",
            "reloadScale",
            "reloadTimeMs",
            "adsTimeMs",
            "clipSizeScale",
            "clipSize",
            "maxAmmoScale",
            "maxAmmo",
            "spreadScale",
            "recoilScale",
            "moveSpeedScale",
            "camoPath",
            "fireSoundPath",
            "reloadSoundPath",
            "hideTags",
            "attachModels",
        ] {
            assert!(
                pap_obj.contains_key(expected_key),
                "missing expected camelCase key '{expected_key}' in weapons/cw_ak47_pap.json"
            );
        }
        assert_eq!(pap_obj["attachModels"][0]["tag"], "tag_sight_on");
        assert_eq!(pap_obj["attachModels"][0]["model"], "attach_t9_reflex");

        // Verify WEAPONFILE\ auto-mapped fields (sec -> ms conversion, hideTags, sounds).
        let base_json_path = dir.path().join("weapons").join("cw_ak47_base.json");
        let base_val: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&base_json_path).expect("read base json"))
                .expect("parse base json");
        assert_eq!(base_val["displayName"], "AK-47 Custom");
        assert_eq!(base_val["damage"], 165);
        assert_eq!(base_val["minDamage"], 110);
        assert_eq!(base_val["fireTimeMs"], 100);
        assert_eq!(base_val["reloadTimeMs"], 2150);
        assert_eq!(base_val["adsTimeMs"], 220);
        assert_eq!(base_val["clipSize"], 30);
        assert_eq!(base_val["maxAmmo"], 8);
        assert_eq!(base_val["hideTags"], serde_json::json!(["tag_scope", "tag_silencer"]));
        assert_eq!(
            receipt.profiles[1].fire_sound_alias.as_deref(),
            Some("wpn_cw_ak47_fire_plr")
        );
        assert_eq!(
            receipt.profiles[1].reload_sound_alias.as_deref(),
            Some("wpn_cw_ak47_reload_plr")
        );

        // Verify manifest and GSC/GSC++ snippets.
        assert!(dir.path().join("se_weapon_profiles.json").is_file());
        assert!(receipt.gsc_snippet.contains("SE_CreateWeaponProfile(\"cw_ak47_pap\""));
        assert!(receipt
            .gsc_snippet
            .contains("player SE_ApplyWeaponProfile(\"ak47_zm\", \"cw_ak47_pap\");"));
        assert!(receipt
            .gsc_snippet
            .contains("SE_LoadWeaponOverride(\"ak47_zm\", \"weapons/cw_ak47_pap.json\")"));
        assert!(receipt
            .gsc_snippet
            .contains("get_se_weapon_recoil_spray(profile_id)"));
        assert!(receipt
            .gscpp_snippet
            .contains("namespace af_weapon_profiles"));
        assert!(receipt.gscpp_snippet.contains("get_recoil_spray"));

        // Validation rejects path traversal, leading slashes, control chars, and out-of-range values.
        assert!(validate_safe_rel_asset_path("camoPath", "../evil.dds").is_err());
        assert!(validate_safe_rel_asset_path("camoPath", "/abs/path.dds").is_err());
        assert!(validate_safe_rel_asset_path("camoPath", "audio/bad\x07.ogg").is_err());
        assert!(validate_safe_rel_asset_path("camoPath", "C:drive.dds").is_err());

        let bad_path = WeaponProfileInput {
            profile_id: "bad_path".into(),
            camo_path: Some("textures/../../secret.dds".into()),
            ..Default::default()
        };
        assert!(build_weapon_profiles(dir.path(), &[bad_path]).is_err());

        let bad_damage_scale = WeaponProfileInput {
            profile_id: "bad_scale".into(),
            damage_scale: Some(150.0),
            ..Default::default()
        };
        assert!(build_weapon_profiles(dir.path(), &[bad_damage_scale]).is_err());

        let bad_damage = WeaponProfileInput {
            profile_id: "bad_dmg".into(),
            damage: Some(250_000),
            ..Default::default()
        };
        assert!(build_weapon_profiles(dir.path(), &[bad_damage]).is_err());
    }
}
