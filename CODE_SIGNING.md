# Code signing policy

**Status: releases are not signed yet.** Braise is preparing its application to the SignPath Foundation program for open source projects. Once the project is accepted, the following applies to Windows releases:

> Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org)

Windows will then show "SignPath Foundation" as the publisher.

## Team roles

- Committers and reviewers: [BlaMacfly](https://github.com/BlaMacfly)
- Approvers: [BlaMacfly](https://github.com/BlaMacfly)

Changes proposed by anyone else (pull requests) are reviewed by a committer before they are merged. Every release is approved manually before it is signed.

## What is signed

Only `Braise.exe`, built from this repository by [GitHub Actions](.github/workflows/windows.yml) on GitHub-hosted runners. Braise does not sign the third-party programs it downloads at the user's request (llama.cpp, whisper.cpp, Piper).

## Privacy policy

See [PRIVACY.md](PRIVACY.md).

## Uninstalling

See "Uninstalling" in the [README](README.en.md#uninstalling).

## Reporting a problem

If you think a signed file breaks this policy, [open an issue](https://github.com/BlaMacfly/Braise/issues).

---

## Pour le mainteneur : activer la signature

Une fois le projet accepté par SignPath :

1. Dans SignPath, ajouter le système de compilation « GitHub.com » et le lier au projet.
2. Y copier la configuration [`.signpath/artifact-configuration.xml`](.signpath/artifact-configuration.xml).
3. Dans GitHub, *Settings → Secrets and variables → Actions* :
   - secret `SIGNPATH_API_TOKEN` ;
   - variables `SIGNPATH_ORGANIZATION_ID`, `SIGNPATH_PROJECT_SLUG` et `SIGNPATH_SIGNING_POLICY_SLUG`.
4. Mettre à jour le paragraphe « Status » en haut de cette page.

Publier une version : changer `version` dans `Cargo.toml`, mettre `Cargo.lock` à jour, commiter, puis pousser le tag `vX.Y.Z`. GitHub compile l'exe, attend l'approbation dans SignPath et prépare une release en brouillon. La publier lance la fabrication de l'AppImage.
