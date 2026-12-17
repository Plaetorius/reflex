# Installing Reflex

Reflex needs macOS 14 or later. Installing replaces only `Reflex.app`; your
settings, routes, history and logs in `~/Library/Application Support/Reflex`
are kept.

## From a disk image

1. Open `Reflex-<version>.dmg` and drag Reflex into Applications.
2. Open Reflex from Applications. If the image is not notarized, macOS
   refuses it the first time: open System Settings > Privacy & Security and
   click Open Anyway (or Control-click Reflex > Open).
3. Grant the permissions below.

Check the download against the SHA-256 printed when the image was made:
`shasum -a 256 Reflex-<version>.dmg`.

## From source

```sh
crates/reflex-app/scripts/install.sh            # build, then install
crates/reflex-app/scripts/install.sh Reflex-0.1.0.dmg   # or install a DMG
crates/reflex-app/scripts/install.sh path/to/Reflex.app # or an app
```

The script asks before replacing an existing `/Applications/Reflex.app`
(`--yes` skips the question) and stops if Reflex is running. Set
`INSTALL_DIR` to install elsewhere.

## Permissions

In System Settings > Privacy & Security, allow Reflex under:

- **Accessibility**: required; Reflex reads and acts in the front app.
- **Input Monitoring**: for the hold-to-talk key.
- **Microphone**: for speech; macOS asks the first time you talk.

The command field (Option+Space) needs none. A build signed ad hoc (no
`SIGN_IDENTITY`) loses these grants at every reinstall: remove Reflex from
each list and add it again. To start at login: System Settings > General >
Login Items > add Reflex.

## Making a disk image

```sh
crates/reflex-app/scripts/bundle.sh   # builds target/reflex-app/Reflex.app
crates/reflex-app/scripts/dmg.sh      # makes target/reflex-app/Reflex-<version>.dmg
```

Optional environment: `SIGN_IDENTITY` (a code-signing identity, name or hash)
signs the app and the image; `NOTARY_PROFILE` (a keychain profile from
`xcrun notarytool store-credentials`) notarizes and staples the image.
Without them the image is unsigned and the script says so. Notarization also
needs a Developer ID identity and the hardened runtime on the app. Build it with `HARDENED=1 SIGN_IDENTITY=... bash crates/reflex-app/scripts/bundle.sh`.
