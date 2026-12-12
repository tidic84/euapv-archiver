# Copie corrigée de xattr 0.2.3

`gpui` 0.2.2 dépend (via `zed-async-tar`) de `xattr` 0.2.3, qui ne compile plus
avec les versions récentes de `libc` : la constante `libc::ENOATTR` n'existe plus
sur Linux. Cette copie est identique à la version publiée sur crates.io, à une
seule différence près dans `src/sys/mod.rs` : sur Linux et Android, `ENOATTR`
vaut `libc::ENODATA` (c'est la même valeur côté noyau).

Elle est branchée par `[patch.crates-io]` dans le `Cargo.toml` racine. On pourra
la supprimer dès que gpui n'en dépendra plus. Licence : MIT ou Apache-2.0
(fichiers joints), auteur Steven Allen.
