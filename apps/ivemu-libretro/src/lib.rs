//! ivemu as a dual-export core library: exports both emuforge's native zero-overhead C ABI
//! (`emuforge_*`) and the libretro ABI (`retro_*`) over `ivemu::CORE`.

fn identify(path: &std::path::Path) -> Result<forge_c::Identity, String> {
    // Match `ivemu-lab`: unpack `.int`/`.bin`/`.rom` payload from `.zip` archives before hashing.
    let bytes = forge_c::forge_app::files::read_game(path, &["int", "bin", "rom"])?;
    Ok(forge_c::Identity {
        id: forge_c::forge_app::files::game_id(&bytes),
        ..forge_c::Identity::default()
    })
}

const ASSETS: forge_c::Assets = forge_c::Assets {
    system_id: "intellivision",
    system_name: "Intellivision",
    controller_svg: Some(include_str!("../../../assets/controller/ivemu-controller.svg")),
    controller_layout: Some(include_str!("../../../assets/controller/ivemu-layout.toml")),
    icon_png: Some(include_bytes!("../../../packaging/linux/ivemu.png")),
    license: "MPL-2.0",
    repository: "emuforge/ivemu",
    identify: Some(identify),
};

forge_libretro::export!(ivemu::CORE);
forge_c::export!(ivemu::CORE, ASSETS);
