# Releasing MINNOWS

The Windows and Linux apps are released separately, from the same commit.

| | Version is in | Tag | Release |
|---|---|---|---|
| Windows | `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` (and its `Cargo.lock` entry) | `v0.1.3` | built by GitHub Actions |
| Linux | `electron/package.json` | `linux-0.2.2` | built on a Linux machine and uploaded |

The Windows release is the one marked **Latest** on GitHub, because the
website's Windows download points at `releases/latest`. Linux releases are
published as ordinary releases and the website links to them by tag.

## 1. Prepare

1. Update [CHANGELOG.md](../CHANGELOG.md).
2. Bump the versions above.
3. If the Linux version changed, update the two `releases/tag/linux-…` links in
   `site/index.html`.
4. Make sure the checks pass (see [DEVELOPING.md](DEVELOPING.md#tests-and-checks)),
   then commit and push to `main`.

## 2. Windows

Push a tag; `.github/workflows/release.yml` builds the installer and attaches
it to a **draft** release:

```bash
git tag v0.1.3
git push origin v0.1.3
```

Check the draft on GitHub, install it once, then publish it as the latest
release.

## 3. Linux

On a Linux machine (Ubuntu 24.04 is what we test on), from a clean checkout of
the same commit:

```bash
cd electron
npm install
npm run dist -- --linux
cd dist
sha256sum MINNOWS-*-x86_64.AppImage MINNOWS-*-amd64.deb > SHA256SUMS-linux.txt
```

Start the app once to check it opens. Then create the release with the
AppImage, the `.deb` and `SHA256SUMS-linux.txt`, without marking it latest:

```bash
gh release create linux-0.2.2 --title "MINNOWS for Linux 0.2.2 (preview)" \
  --latest=false --notes-file notes.md \
  MINNOWS-0.2.2-x86_64.AppImage MINNOWS-0.2.2-amd64.deb SHA256SUMS-linux.txt
```

## 4. Check

- The website's download buttons and every file in both releases download.
- `releases/latest` is the Windows release.
- The release notes say what changed in plain words, and that the app is
  unofficial and not made by Meta.

## Installers are not signed yet

Neither installer is code-signed. Windows SmartScreen shows "Windows protected
your PC" (users click **More info**, then **Run anyway**); the Linux release
gives checksums instead. Signing is planned.
