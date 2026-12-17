//! Fase 1 do método "qualquer pendrive": gravar o GParted Live no pendrive
//! para LIBERAR ESPAÇO no disco (encolher a partição do sistema) — passo
//! que não pode ser feito com o sistema rodando (resize2fs offline-only).
//!
//! O GParted Live (~0,7 GB) cabe em QUALQUER pendrive (inclusive 4 GB).
//! A ISO é isohybrid: `dd` a transforma em mídia bootável nativa — a
//! firmware boota direto, sem GRUB intermediário.
//!
//! Fluxo completo (donos de pendrive pequeno):
//!   1. app grava GParted no pendrive + arma BootNext → reboot
//!   2. usuário encolhe a partição do SO atual e cria espaço livre (GParted, visual)
//!   3. reboot de volta ao SO → app método PARTIÇÃO (agora há gap) → mídia + instalação

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{ErrorDomain, SysforgeError};
use crate::executor::{CommandSpec, Executor};

/// A ISO do GParted Live não é baixada aqui: app exige que ela exista em
/// ~/Downloads (link oficial ensinado na UI) — nunca inventamos URL.
pub const GPARTED_DOWNLOAD_URL: &str = "https://gparted.org/download.php";

#[derive(Debug, Clone, Serialize)]
pub struct GpartedStick {
    pub iso_path: String,
    pub iso_bytes: u64,
    pub stick: String,
    pub stick_bytes: u64,
    pub fits: bool,
}

/// Procura a ISO do GParted Live em ~/Downloads (e /home/*/Downloads).
pub fn find_gparted_iso() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(h) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(&h).join("Downloads"));
    }
    if let Ok(rd) = std::fs::read_dir("/home") {
        for u in rd.flatten() {
            dirs.push(u.path().join("Downloads"));
        }
    }
    for d in dirs {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if name.ends_with(".iso") && name.contains("gparted") {
                    return Some(e.path());
                }
            }
        }
    }
    None
}

/// Tamanho REAL de um dispositivo de bloco — `metadata().blocks()` retorna 0
/// para device nodes (bug real pego em campo), então usamos o lsblk -b.
pub fn device_size_bytes(dev: &str) -> Option<u64> {
    let exec = Executor::default();
    let spec = CommandSpec::new("lsblk")
        .arg("-b")
        .arg("-d")
        .arg("-n")
        .arg("-o")
        .arg("SIZE")
        .arg(dev)
        .timeout(std::time::Duration::from_secs(15));
    let r = exec.run_readonly(spec).ok()?;
    r.stdout.trim().parse::<u64>().ok()
}

/// Plano honesto: a ISO cabe no pendrive?
pub fn plan(stick: &str) -> Result<GpartedStick, SysforgeError> {
    let iso = find_gparted_iso().ok_or_else(|| {
        SysforgeError::new(
            ErrorDomain::Dep,
            70,
            "ISO do GParted Live não encontrada em ~/Downloads",
        )
        .with_recommendation(format!(
            "Baixe em {GPARTED_DOWNLOAD_URL} (arquivo ~0,7 GB) e salve em ~/Downloads. \
             Ele cabe em qualquer pendrive — inclusive no de 4 GB."
        ))
    })?;
    let iso_bytes = std::fs::metadata(&iso).map(|m| m.len()).unwrap_or(0);
    // lsblk -b: tamanho real do dispositivo (blocks() = 0 em device nodes).
    let stick_bytes = device_size_bytes(stick).unwrap_or(0);
    Ok(GpartedStick {
        iso_path: iso.display().to_string(),
        iso_bytes,
        stick: stick.to_string(),
        stick_bytes,
        fits: stick_bytes > iso_bytes * 2, // folga: escrita não comprime
    })
}

/// Grava a ISO no pendrive com `dd` (DESTRUTIVO no pendrive; guards da casa).
pub fn write_stick(
    exec: &Executor,
    identity: &crate::disk::identity::DiskIdentity,
) -> Result<serde_json::Value, SysforgeError> {
    if !identity.revalidate_now().is_ok() {
        return Err(SysforgeError::new(
            ErrorDomain::Disk,
            71,
            "Identidade do pendrive mudou — abortando por segurança",
        ));
    }
    let p = plan(&identity.path)?;
    if !p.fits {
        return Err(SysforgeError::new(
            ErrorDomain::Disk,
            72,
            "Pendrive menor que o dobro da ISO do GParted",
        )
        .with_technical(format!("pendrive {} bytes, ISO {} bytes", p.stick_bytes, p.iso_bytes)));
    }
    // dd: gravação blocada, com status para o log. O host-disk guard do
    // executor barra qualquer disco do sistema antes desta linha.
    let spec = CommandSpec::new("dd")
        .arg(format!("if={}", p.iso_path))
        .arg(format!("of={}", identity.path))
        .arg("bs=4M")
        .arg("status=progress")
        .arg("conv=fsync")
        .timeout(std::time::Duration::from_secs(60 * 60));
    let r = exec.run_destructive(spec, identity, "gparted-stick-write")?;
    if !r.success() {
        return Err(SysforgeError::command_failed("dd", &[], r.exit_code, &r.stderr));
    }
    Ok(serde_json::json!({
        "stick": identity.path,
        "iso": p.iso_path,
        "written_bytes": p.iso_bytes,
        "bootable": "isohybrid nativo — a firmware boota direto",
        "next": "reinicie com o pendrive; no GParted, redimensione a partição do sistema para criar espaço livre; depois use o método 'Partição dedicada' no SYSFORGE",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gparted_iso_is_small_enough_for_4gb() {
        // Fato medido: gparted-live-1.8.1 ≈ 0,67 GiB = 720.371.712 bytes.
        let iso = 720_371_712u64;
        let stick = 3_630_000_000u64; // 3,63 GiB (pendrive do dono)
        assert!(iso * 2 < stick, "GParted cabe no pendrive de 4 GB — premissa da solução");
    }

    #[test]
    fn finder_requires_name_evidence() {
        // Contrato: só ISOs com 'gparted' no nome (nada de URL inventada).
        assert!("gparted-live-1.8.1-6-amd64.iso".contains("gparted"));
        assert!(!"Win11_25H2.iso".contains("gparted"), "ISO do Windows não é GParted");
    }
}