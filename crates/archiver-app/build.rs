//! Intègre le logo d'Agora à l'exécutable Windows : icône du fichier, du raccourci et de la
//! fenêtre (GPUI charge l'icône n° 1 des ressources).

fn main() {
    println!("cargo:rerun-if-changed=assets/agora.rc");
    println!("cargo:rerun-if-changed=assets/agora.ico");
    #[cfg(windows)]
    embed_resource::compile("assets/agora.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("ressource Windows de l'icône");
}
