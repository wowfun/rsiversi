macro_rules! preset {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!("../../presets/", $name, "/agent.profile.toml")),
            include_bytes!(concat!("../../presets/", $name, "/preset.toml")),
        )
    };
}

pub(crate) const SHIPPED_PRESETS: &[(&str, &[u8], &[u8])] = &[
    preset!("deploy-check"),
    (
        "workflow",
        concat!(
            include_str!("../../presets/standard/agent.profile.toml"),
            "\n",
            include_str!("../../presets/workflow/enable-program.toml")
        )
        .as_bytes(),
        include_bytes!("../../presets/workflow/preset.toml"),
    ),
    preset!("standard"),
    preset!("chat"),
    preset!("minimal"),
    preset!("acp-internal"),
];
