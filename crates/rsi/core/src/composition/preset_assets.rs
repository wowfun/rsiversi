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
    preset!("automation"),
    preset!("workflow"),
    preset!("standard"),
    preset!("acp-internal"),
];
