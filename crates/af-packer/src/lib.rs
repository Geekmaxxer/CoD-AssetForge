//! CoD-AssetForge zone staging, OpenAssetTools linking, FastFile binary post-patching,
//! deterministic `.iwd` archiving, LinkerMod-SE manifests, and round-trip pack verification.

pub mod ff_patcher;
pub mod iwd;
pub mod lmse;
pub mod loose_pack;
pub mod oat_driver;
pub mod pipeline;
pub mod readiness_audit;
pub mod staging;
pub mod verify;

pub use ff_patcher::{
    compress_fastfile, decompress_fastfile_payload, iwi_format_to_d3dfmt, parse_fastfile_header,
    patch_t4_ff_gfx_images, patch_t5_ff_gfx_images, patch_t5_ff_xmodel_highmip_bounds,
    read_fastfile_header, FastFileHeader, GfxImagePatchReport, HighMipPatchReport,
    ImagePatchEntry, ImageSemantic, FASTFILE_HEADER_SIZE, FASTFILE_MAGIC, IWI_V13_HEADER_SIZE,
    IWI_V6_HEADER_SIZE, T4_FASTFILE_VERSION, T4_GFX_IMAGE_SIZE, T5_FASTFILE_VERSION,
    T5_GFX_IMAGE_SIZE, T5_XMODEL_SIZE, XFILE_BLOCK_VIRTUAL_OFFSET, XFILE_HEADER_SIZE,
};
pub use iwd::{
    build_iwd_archive, list_iwd_entries, normalize_iwd_path, IwdEntry, IwdReceipt, IwdSource,
};
pub use lmse::{validate_lmse_relative_path, LmseManifest};
pub use loose_pack::{
    build_loose_pack_pipeline, LooseAnimatedImageEntry, LooseFlipbookSpec, LooseFontManifestEntry,
    LooseFontSpec, LooseFontsManifest, LooseLmseManifest, LooseMusicGroupSpec, LoosePackReceipt,
    LoosePackSpec, LooseTextureManifestEntry, LooseTextureSpec, LooseTexturesManifest,
};
pub use oat_driver::{
    parse_unlinker_list_output, run_oat_linker, run_oat_unlinker_verify, ListedAsset,
    OatRunResult, UnlinkVerifyResult,
};
pub use pipeline::{
    audit_budget_pipeline, bake_material_pipeline, build_and_verify_pack_pipeline,
    convert_iwi_pipeline, default_bonemap_for_profile, inspect_path, load_builtin_bonemap,
    load_techset_presets, parse_material_class, pool_counts_from_stage, port_anim_pipeline,
    port_audio_pipeline, port_enemy_pipeline, port_model_pipeline, port_weapon_pipeline,
    resolve_blender_script, sanitize_asset_id, AnimOutputFormat, BakeMaterialOptions,
    BakeMaterialReceipt, BakedImageReceipt, ConvertIwiOptions, ConvertIwiReceipt, IwdFileSpec,
    ModelOutputFormat, PackBuildOptions, PackBuildReceipt, PackBuildSpec, PortAnimOptions,
    PortAnimReceipt, PortAudioOptions, PortAudioReceipt, PortEnemyOptions, PortEnemyReceipt,
    PortModelOptions, PortModelReceipt, PortWeaponOptions, PortWeaponReceipt,
};
pub use readiness_audit::{
    audit_asset_pack_pipeline, AssetKindFilter, AssetPackAuditOptions, AssetPackReadinessReport,
    AssetReadinessEntry, ReadinessStatus,
};
pub use staging::{
    default_stock_ignore_entries, stage_oat_project, IgnoreAssetEntry, PartClassificationEntry,
    StageSpec, StagedProject, XModelLodStage, XModelStageEntry, XModelType,
    DEFAULT_STOCK_IGNORE_NAME,
};
pub use verify::{
    parse_zone_verify_json, run_zone_verify, verify_pack_end_to_end, PackVerificationReceipt,
    ZoneVerifyIssue, ZoneVerifyReport,
};
