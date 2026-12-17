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

    // Normaliza GRUB_DEFAULT para UMA linha `saved` e devolve o texto novo.
/// BUG REAL (pego em campo): /etc/default/grub pode ter GRUB_DEFAULT=0
/// (linha 6, do Mint) E GRUB_DEFAULT=saved (linha 42) — com duplicata o
/// grub-mkconfig usa a primeira e IGNORA o saved: o grub-reboot arma, o
/// GRUB consome o next_entry vazio e boota o Mint de volta.
fn normalize_grub_default(default_grub: &str) -> Option<String> {
    let defs: Vec<&str> = default_grub.lines().filter(|l| l.trim().starts_with("GRUB_DEFAULT=")).collect();
    let saved_only = defs.len() == 1 && defs[0].trim() == "GRUB_DEFAULT=saved";
    if saved_only {
        return None;
    }
    let mut kept: Vec<&str> = default_grub
        .lines()
        .filter(|l| !l.trim().starts_with("GRUB_DEFAULT="))
        .collect();
    kept.push("# SYSFORGE: UMA definição apenas — permite boot one-shot via grub-reboot");
    kept.push("GRUB_DEFAULT=saved");
    let mut text = kept.join("\n");
    text.push('\n');
    Some(text)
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

    // GRUB_DEFAULT=saved — normaliza duplicatas (grub-reboot é ignorado sem isto).
    let default_grub = std::fs::read_to_string("/etc/default/grub").unwrap_or_default();
    if let Some(fixed) = normalize_grub_default(&default_grub) {
        std::fs::write("/etc/default/grub", fixed)?;
        tracing::warn!("GRUB_DEFAULT normalizado para 'saved' (boot one-shot agora honrado)");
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

    // VERIFICAÇÃO DE VERDADE: ler o grubenv — se next_entry não estiver
    // armado, NÃO professamos sucesso (evita o reboot que volta pro Mint).
    let env_spec = CommandSpec::new("grub-editenv")
        .arg("list")
        .timeout(std::time::Duration::from_secs(15));
    let env_out = exec.run_readonly(env_spec).ok().map(|r| r.stdout).unwrap_or_default();
    let armed = env_out.contains(&format!("next_entry={ENTRY_TITLE}"));
    if !armed {
        return Err(SysforgeError::new(
            ErrorDomain::Boot,
            24,
            "grub-reboot não confirmou o armamento (next_entry vazio no grubenv)",
        )
        .with_technical(env_out.trim().to_string())
        .with_recommendation(
            "Reinicie e escolha a entrada SYSFORGE no menu do GRUB manualmente (uma vez); \
             depois o one-shot fica ativo.",
        ));
    }

    Ok(serde_json::json!({
        "entry_file": GRUB_LIVE_ENTRY_FILE,
        "iso": iso.display().to_string(),
        "armed": armed,
        "next_entry": env_out.trim(),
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
    fn duplicate_grub_default_is_normalized() {
        // Caso REAL desta máquina: duas definições (Mint linha 6 + SYSFORGE linha 42).
        let dup = "GRUB_TIMEOUT=5\nGRUB_DEFAULT=0\nGRUB_CMDLINE_LINUX=\"\"\nGRUB_DEFAULT=saved\n";
        let fixed = normalize_grub_default(dup).expect("duplicata deve ser normalizada");
        let defs: Vec<&str> = fixed.lines().filter(|l| l.trim().starts_with("GRUB_DEFAULT=")).collect();
        assert_eq!(defs.len(), 1, "deve sobrar UMA definição");
        assert_eq!(defs[0].trim(), "GRUB_DEFAULT=saved");
        assert!(fixed.contains("GRUB_TIMEOUT=5"), "o resto do arquivo é preservado");
    }

    #[test]
    fn clean_saved_default_is_untouched() {
        let clean = "GRUB_TIMEOUT=5\nGRUB_DEFAULT=saved\n";
        assert!(normalize_grub_default(clean).is_none(), "já correto: não mexe");
    }

    #[test]
    fn plain_zero_default_becomes_saved() {
        let plain = "GRUB_DEFAULT=0\n";
        let fixed = normalize_grub_default(plain).unwrap();
        assert!(fixed.contains("GRUB_DEFAULT=saved") && !fixed.contains("GRUB_DEFAULT=0"));
    }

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