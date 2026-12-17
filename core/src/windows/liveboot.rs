//! Boot de ISO live DIRETO pelo GRUB — sem pendrive nenhum.
//!
//! O GRUB já é o bootloader da máquina (Boot0000). Ele consegue montar uma
//! ISO como arquivo (loopback) e bootar o kernel/initrd de dentro dela. Com
//! `findiso=` o live-boot (Debian/Ubuntu/GParted) acha a ISO na partição e
//! monta o squashfs — o sistema live roda inteiro a partir do arquivo.
//!
//! Uso no fluxo SYSFORGE (dono com pendrive defeituoso/pequeno):
//!   1. app escreve a entrada "SYSFORGE — GParted Live" + arma one-shot
//!   2. usuário reinicia → GParted Live abre (do HD!) → redimensiona partição
//!   3. volta ao SO → método PARTIÇÃO dedicada → instala o Windows
//!
//! Parâmetros extraídos do grub.cfg OFICIAL da ISO (nada inventado).

use std::path::{Path, PathBuf};

use crate::error::{ErrorDomain, SysforgeError};
use crate::executor::{CommandSpec, Executor};
use crate::windows::resizeusb::{find_gparted_iso, GPARTED_DOWNLOAD_URL};

/// Entrada dedicada do GRUB (arquivo próprio = reversão trivial).
pub const GRUB_LIVE_ENTRY_FILE: &str = "/etc/grub.d/41_sysforge_live";
/// Título estável — o grub-reboot usa o nome.
pub const ENTRY_TITLE: &str = "SYSFORGE — GParted Live (redimensionar partições)";

/// Gera o bloco `40_custom`-style (executável pelo grub-mkconfig).
pub fn entry_text(iso: &Path) -> String {
    let iso = iso.display().to_string();
    format!(
        r#"#!/bin/sh
exec tail -n +3 $0
# SYSFORGE — boot de ISO live pelo GRUB (sem pendrive).
# Parâmetros do grub.cfg oficial do GParted Live + findiso.
menuentry "{ENTRY_TITLE}" {{
    set isofile="{iso}"
    loopback loop "$isofile"
    linux (loop)/live/vmlinuz boot=live union=overlay username=user config components loglevel=3 noswap net.ifnames=0 nosplash findiso="$isofile"
    initrd (loop)/live/initrd.img
}}
"#
    )
}

/// Escreve a entrada, atualiza o GRUB e arma o próximo boot nela.
pub fn prepare(exec: &Executor) -> Result<serde_json::Value, SysforgeError> {
    let iso = find_gparted_iso().ok_or_else(|| {
        SysforgeError::new(
            ErrorDomain::Dep,
            73,
            "ISO do GParted Live não encontrada em ~/Downloads",
        )
        .with_recommendation(format!("Baixe em {GPARTED_DOWNLOAD_URL} (~0,7 GB)."))
    })?;

    // GRUB_DEFAULT=saved é pré-requisito do grub-reboot (idempotente).
    let default_grub = std::fs::read_to_string("/etc/default/grub").unwrap_or_default();
    if !default_grub.lines().any(|l| {
        let t = l.trim();
        t == "GRUB_DEFAULT=saved" || t.starts_with("GRUB_DEFAULT=\"saved\"")
    }) {
        let mut text = default_grub.trim_end().to_string();
        if !text.is_empty() { text.push('\n'); }
        text.push_str("# SYSFORGE: permite boot one-shot via grub-reboot\nGRUB_DEFAULT=saved\n");
        std::fs::write("/etc/default/grub", text)?;
    }

    let entry = entry_text(&iso);
    std::fs::write(GRUB_LIVE_ENTRY_FILE, entry)?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(GRUB_LIVE_ENTRY_FILE, std::fs::Permissions::from_mode(0o755))?;

    let spec = CommandSpec::new("update-grub").timeout(std::time::Duration::from_secs(120));
    let r = exec.run_low_risk(spec)?;
    if !r.success() {
        return Err(SysforgeError::command_failed("update-grub", &[], r.exit_code, &r.stderr));
    }

    // grub-reboot: próximo boot na entrada (one-shot; BootOrder intacto).
    let rb = CommandSpec::new("grub-reboot").arg(ENTRY_TITLE).timeout(std::time::Duration::from_secs(30));
    let r = exec.run_low_risk(rb)?;
    if !r.success() {
        return Err(SysforgeError::command_failed("grub-reboot", &[], r.exit_code, &r.stderr)
            .with_recommendation("No boot, escolha a entrada do SYSFORGE no menu do GRUB manualmente (uma vez)."));
    }

    Ok(serde_json::json!({
        "entry_file": GRUB_LIVE_ENTRY_FILE,
        "iso": iso.display().to_string(),
        "armed": true,
        "next_boot": ENTRY_TITLE,
        "note": "reiniciar entra no GParted Live direto do HD — sem pendrive",
    }))
}

/// Remove a entrada e restaura o boot normal.
pub fn revert(exec: &Executor) -> Result<(), SysforgeError> {
    let _ = std::fs::remove_file(GRUB_LIVE_ENTRY_FILE);
    let spec = CommandSpec::new("update-grub").timeout(std::time::Duration::from_secs(120));
    let r = exec.run_low_risk(spec)?;
    if !r.success() {
        return Err(SysforgeError::command_failed("update-grub", &[], r.exit_code, &r.stderr));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_uses_official_gparted_params_plus_findiso() {
        let t = entry_text(Path::new("/home/u/Downloads/gparted.iso"));
        // Parâmetros do grub.cfg oficial do GParted Live (extraídos da ISO real):
        assert!(t.contains("boot=live"), "boot do live-boot");
        assert!(t.contains("union=overlay"));
        assert!(t.contains("username=user"));
        assert!(t.contains("config components"));
        // O nosso diferencial (boot da ISO como arquivo):
        assert!(t.contains("loopback loop"), "GRUB monta a ISO como dispositivo");
        assert!(t.contains("/live/vmlinuz"), "kernel dentro da ISO (path real)");
        assert!(t.contains("/live/initrd.img"), "initrd dentro da ISO (path real)");
        assert!(t.contains("findiso="), "findiso permite ao initramfs achar a ISO na partição");
        assert!(t.contains("exec tail -n +3"), "bloco do grub.d precisa do header executável");
    }
}