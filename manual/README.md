# User manual

- [English](en.md)
- [Deutsch](de.md)

## Keeping it current

Any change to what the jury or the operator sees or does (a button, a key,
a setting, a message, a default value, a behaviour) updates **both**
manuals in the same change. The two files have the same structure, section
for section, so a change goes into the same place in each.

- Use the exact wording the app shows: English from the source, German
  from the table in `crates/app/src/i18n.rs`.
- Defaults and ranges come from `crates/app/src/config.rs`, default keys
  from `crates/app/src/keys.rs`.
- The manual is for the people at the meet. Developer details (command-line
  flags, test tools, internals) belong in `docs/`.
