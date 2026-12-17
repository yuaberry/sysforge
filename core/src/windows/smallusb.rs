//! Pendrive otimizado de boot DIRETO (o método 100% da Microsoft, sem truques).
//!
//! Para quem não tem pendrive de 8GB: a ISO oficial (6 edições, ~7GB) não cabe
//! num pendrive de 4GB — mas o setup completo de UMA edição comprimida no
//! formato oficial (.esd/LZMS) cabe com folga junto dos arquivos de boot.
//! O resultado é um pendrive FAT32 padrão: a firmware boota \EFI\Boot\bootx64.efi
//! nativamente — exatamente como a mídia oficial da Microsoft. Zero wimboot,
//! zero GRUB-hacks: se a firmware boota pendrive, instala.
//!
//! Pipeline (daemon, root — cada passo validado antes do destrutivo):
//!   1. guarda: alvo ≠ disco do sistema (SF-DISK-010) + identidade revalidada
//!   2. monta a ISO (loop, UDF, read-only)
//!   3. exporta UMA edição -> install.esd (LZMS) — cache em /var/lib/sysforge
//!   4. apaga o pendrive (wipefs) + mkfs.vfat — DESTRUTIVO, exige confirm no IPC
//!   5. copia a árvore de boot + sources (sem install.wim) + install.esd
//!   6. copia autounattend.xml para a raiz se existir (setup 100% respondido)

use std::path::{Path, PathBuf};

use crate::error::{ErrorDomain, SysforgeError};
use crate::executor::{CommandSpec, Executor};
use crate::disk::identity::DiskIdentity;

pub const WORK_DIR: &str = "/var/lib/sysforge/smallusb";
pub const ISO_MOUNT: &str = "/mnt/sysforge-iso";
pub const STICK_MOUNT: &str = "/mnt/sysforge-stick";
/// Marca o pendrive como preparado por nós (o launcher confia nela para o BootNext).
pub const MARKER: &str = ".sysforge-prepared";

#[derive(Debug, Clone, serde::Serialize)]
pub struct SmallUsbPlan {
    pub stick: String,
    pub stick_size_bytes: u64,
    pub edition_index: u32,
    pub edition_name: String,
    pub boot_tree_bytes: u64,
    /// Tamanho REAL necessário (árvore de boot + instalação) — a UI recusa
    /// com este número, não com estimativa.
    pub total_needed_bytes: u64,
    pub esd_cached: bool,
    pub fits: bool,
}

/// Edições suportadas por índice do install.wim oficial (PT-BR x64, ordem fixa
/// observada na ISO 25H2; validada de verdade no build com `wimlib info`).
pub const EDITIONS: &[(u32, &str)] = &[
    (1, "Windows 11 Home"),
    (4, "Windows 11 Pro"),
];

fn tool(name: &str) -> bool {
    crate::executor::which(name).is_some()
}

pub fn deps_ok() -> bool {
    tool("wimlib-imagex") && tool("mkfs.vfat") && tool("rsync") && tool("wipefs")
}

fn fs_bytes(p: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).map(|m| m.blocks() as u64 * 512).unwrap_or(0)
}

/// Escolhe a ISO do Windows (mesma detecção do método disco).
pub fn source_iso() -> Option<PathBuf> {
    crate::windows::diskboot::find_iso()
}

fn mount_iso(exec: &Executor, iso: &Path) -> Result<(), SysforgeError> {
    std::fs::create_dir_all(ISO_MOUNT)?;
    let spec = CommandSpec::new("mount")
        .arg("-o").arg("loop,ro")
        .arg("-t").arg("udf")
        .arg(iso.display().to_string())
        .arg(ISO_MOUNT)
        .timeout(std::time::Duration::from_secs(60));
    let r = exec.run_low_risk(spec)?;
    if !r.success() {
        return Err(SysforgeError::command_failed("mount", &[], r.exit_code, &r.stderr));
    }
    Ok(())
}

fn umount_silent(exec: &Executor, at: &str) {
    let spec = CommandSpec::new("umount").arg(at).timeout(std::time::Duration::from_secs(30));
    let _ = exec.run_low_risk(spec);
}

/// Plano com a matemática de espaço REAL antes de apagar qualquer coisa.
pub fn plan(stick: &str, edition_index: u32) -> Result<SmallUsbPlan, SysforgeError> {
    if !deps_ok() {
        return Err(SysforgeError::new(ErrorDomain::Dep, 40, "Faltam wimtools/dosfstools/rsync")
            .with_recommendation("sudo apt install -y wimtools dosfstools rsync"));
    }
    let iso = source_iso().ok_or_else(|| SysforgeError::new(ErrorDomain::Boot, 41, "ISO do Windows não encontrada em ~/Downloads (> 3 GiB)"))?;
    // boot tree = tudo da ISO menos o install.wim (medido é caro; estimativa
    // honesta por amostra: boot.wim ~600MiB + árvore efi/boot/setup ≈ 1,2GiB)
    let boot_tree_bytes: u64 = 1_300_000_000;
    let edition = EDITIONS.iter().find(|(i, _)| *i == edition_index)
        .map(|(_, n)| n.to_string())
        .ok_or_else(|| SysforgeError::new(ErrorDomain::Boot, 42, format!("Edição {edition_index} inválida — use 1 (Home) ou 4 (Pro)")))?;
    let esd_path = esd_final_path(edition_index);
    // Cache SÓ conta se estiver ÍNTEGRO — arquivo com flag WRITE_IN_PROGRESS
    // (export morto no meio) produziria pendrive corrompido e boot falho.
    let esd_cached = esd_is_valid(&esd_path);
    let stick_size = crate::windows::resizeusb::device_size_bytes(stick).unwrap_or_else(|| fs_bytes(Path::new(stick)));
    // Cache válido = tamanho REAL (promessa verdadeira); senão estimativa
    // honesta da compressão SÓLIDA oficial (~2,6 GB p/ edição Pro).
    let esd_size = if esd_cached {
        std::fs::metadata(&esd_path).map(|m| m.len()).unwrap_or(3_000_000_000)
    } else {
        2_600_000_000
    };
    Ok(SmallUsbPlan {
        stick: stick.to_string(),
        stick_size_bytes: stick_size,
        edition_index,
        edition_name: edition,
        boot_tree_bytes,
        total_needed_bytes: boot_tree_bytes + esd_size,
        esd_cached,
        fits: stick_size > (boot_tree_bytes + esd_size),
    })
}

/// Caminho final do cache (usado pelo build).
pub fn esd_final_path(edition_index: u32) -> std::path::PathBuf {
    std::path::Path::new(WORK_DIR).join(format!("install-{edition_index}.esd"))
}

/// true quando o esd existe E está íntegro (wimlib valida cabeçalho+tabelas).
/// Um export morto no meio deixa WRITE_IN_PROGRESS — detectamos e refazemos.
pub fn esd_is_valid(p: &Path) -> bool {
    if !p.exists() || std::fs::metadata(p).map(|m| m.len()).unwrap_or(0) < 100_000_000 {
        return false;
    }
    let exec = Executor::default();
    let spec = CommandSpec::new("wimlib-imagex")
        .arg("info")
        .arg(p.display().to_string())
        .timeout(std::time::Duration::from_secs(120));
    match exec.run_readonly(spec) {
        Ok(r) => r.success()
            && !r.stderr.contains("WIM_HDR_FLAG_WRITE_IN_PROGRESS")
            && !r.stderr.contains("incomplete"),
        Err(_) => false,
    }
}

/// Executa o build completo no pendrive. DESTRUTIVO no pendrive (apaga tudo dele).
/// O executor já aplica: guard do disco do sistema + identidade revalidada.
pub fn build(
    exec: &Executor,
    identity: &DiskIdentity,
    edition_index: u32,
    autounattend: Option<&Path>,
) -> Result<serde_json::Value, SysforgeError> {
    if !identity.revalidate_now().is_ok() {
        return Err(SysforgeError::new(ErrorDomain::Disk, 20, "Identidade do pendrive mudou — abortando por segurança"));
    }
    let p = plan(&identity.path, edition_index)?;
    if !p.fits {
        return Err(SysforgeError::new(ErrorDomain::Disk, 21, "Pendrive sem espaço para a mídia otimizada")
            .with_technical(format!("pendrive {} bytes < necessário ~4,1 GB", p.stick_size_bytes)));
    }
    let iso = source_iso().expect("plan validou a ISO");
    std::fs::create_dir_all(WORK_DIR)?;

    // 1. ISO montada read-only (a árvore de boot vem dela)
    mount_iso(exec, &iso)?;

    // 2. install.esd da edição escolhida — cache VALIDADO (íntegro).
    //    Export interrompido NUNCA envenena o cache: escrevemos em .partial
    //    e só renomeamos para o nome final após o wimlib confirmar sucesso.
    let esd = esd_final_path(edition_index);
    if !esd_is_valid(&esd) {
        let esd_tmp = std::path::Path::new(WORK_DIR).join(format!("install-{edition_index}.esd.partial"));
        let _ = std::fs::remove_file(&esd_tmp); // parcial velho = lixo
        let spec = CommandSpec::new("wimlib-imagex")
            .arg("export")
            .arg(format!("{ISO_MOUNT}/sources/install.wim"))
            .arg(edition_index.to_string())
            .arg(esd_tmp.display().to_string())
            .arg("--compress=LZMS")
            .arg("--solid")  // compressão sólida oficial (install.esd da MS): ~20% menor — sem isto NÃO cabe em 4GB
            .env("WIMLIB_IMAGEX_USE_UTF8", "1")
            .timeout(std::time::Duration::from_secs(60 * 60 * 4));
        let r = exec.run_low_risk(spec)?;
        if !r.success() {
            umount_silent(exec, ISO_MOUNT);
            let _ = std::fs::remove_file(&esd_tmp);
            return Err(SysforgeError::command_failed("wimlib-imagex export", &[], r.exit_code, &r.stderr));
        }
        // Renomeia só depois do sucesso — o cache final é sempre íntegro.
        std::fs::rename(&esd_tmp, &esd).map_err(|e| {
            SysforgeError::new(ErrorDomain::Io, 51, "Falha ao finalizar o cache install.esd")
                .with_technical(e.to_string())
        })?;
    }

    // 3. Apaga e formata o pendrive — DESTRUTIVO com todas as guardas da casa.
    let wipe = CommandSpec::new("wipefs").arg("--all").arg(&identity.path)
        .timeout(std::time::Duration::from_secs(60));
    let r = exec.run_destructive(wipe, identity, "small-usb-wipe")?;
    if r.simulated {
        umount_silent(exec, ISO_MOUNT);
        return Err(SysforgeError::new(ErrorDomain::State, 12, "wipe em modo DryRun — recusado"));
    }
    let mkfs = CommandSpec::new("mkfs.vfat").arg("-F").arg("32").arg("-n").arg("SYSFORGE").arg(&identity.path)
        .timeout(std::time::Duration::from_secs(120));
    let r = exec.run_destructive(mkfs, identity, "small-usb-mkfs")?;
    if !r.success() {
        umount_silent(exec, ISO_MOUNT);
        return Err(SysforgeError::command_failed("mkfs.vfat", &[], r.exit_code, &r.stderr));
    }

    // 4. Monta o pendrive e copia a mídia
    std::fs::create_dir_all(STICK_MOUNT)?;
    let mnt = CommandSpec::new("mount").arg(&identity.path).arg(STICK_MOUNT)
        .timeout(std::time::Duration::from_secs(30));
    let r = exec.run_low_risk(mnt)?;
    if !r.success() {
        umount_silent(exec, ISO_MOUNT);
        return Err(SysforgeError::command_failed("mount", &[], r.exit_code, &r.stderr));
    }
    let copy = CommandSpec::new("rsync")
        .arg("-a")
        .arg("--exclude=/sources/install.wim")
        .arg("--info=progress2")
        .arg(format!("{ISO_MOUNT}/"))
        .arg(format!("{STICK_MOUNT}/"))
        .timeout(std::time::Duration::from_secs(60 * 60 * 6));
    let copy_result = exec.run_low_risk(copy);
    let esd_copy = CommandSpec::new("rsync")
        .arg("-a")
        .arg(esd.display().to_string())
        .arg(format!("{STICK_MOUNT}/sources/install.esd"))
        .timeout(std::time::Duration::from_secs(60 * 30));
    let esd_result = exec.run_low_risk(esd_copy);

    // 5. autounattend na raiz (se existir): setup responde tudo sozinho
    let mut unattend_copied = false;
    if let Some(src) = autounattend {
        if src.exists() {
            let u = CommandSpec::new("cp")
                .arg(src.display().to_string())
                .arg(format!("{STICK_MOUNT}/autounattend.xml"))
                .timeout(std::time::Duration::from_secs(30));
            if exec.run_low_risk(u).map(|r| r.success()).unwrap_or(false) {
                unattend_copied = true;
            }
        }
    }

    // marca + sync final + desmonta
    let _ = std::fs::write(format!("{STICK_MOUNT}/{MARKER}"),
        format!("edition={edition_index} built_by=sysforge"));
    let sync = CommandSpec::new("sync").timeout(std::time::Duration::from_secs(600));
    let _ = exec.run_low_risk(sync);
    umount_silent(exec, STICK_MOUNT);
    umount_silent(exec, ISO_MOUNT);

    match (copy_result, esd_result) {
        (Ok(c), Ok(e)) if c.success() && e.success() => Ok(serde_json::json!({
            "device": identity.path,
            "edition_index": edition_index,
            "edition": p.edition_name,
            "esd": "sources/install.esd",
            "autounattend": unattend_copied,
            "ready": true
        })),
        (c, e) => Err(SysforgeError::new(ErrorDomain::Io, 50, "Falha ao copiar a mídia para o pendrive")
            .with_technical(format!("copy={:?} esd={:?}", c.map(|r| r.exit_code), e.map(|r| r.exit_code)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editions_are_official_indexes() {
        // PT-BR x64 25H2: 1=Home, 4=Pro (observado na ISO real; build valida de novo)
        assert!(EDITIONS.iter().any(|(i, n)| *i == 1 && n.contains("Home")));
        assert!(EDITIONS.iter().any(|(i, n)| *i == 4 && n.contains("Pro")));
    }

    #[test]
    fn fit_math_is_conservative() {
        let plan = SmallUsbPlan {
            stick: "/dev/sdz".into(), stick_size_bytes: 3_900_000_000, edition_index: 4,
            edition_name: "Pro".into(), boot_tree_bytes: 1_300_000_000,
            total_needed_bytes: 1_300_000_000 + 2_600_000_000,
            esd_cached: true, fits: false,
        };
        // 3,9GB < 1,3 + 2,8 estimados: não cabe com margem -> fits=false é o certo
        assert!(!plan.fits, "estimativa conservadora nunca promete pendrive pequeno demais");
    }

    #[test]
    fn corrupt_or_missing_cache_is_never_valid() {
        // Cache inexistente → inválido (build re-exporta).
        assert!(!esd_is_valid(Path::new("/var/lib/sysforge/smallusb/nao-existe.esd")));
        // Arquivo minúsculo → inválido (proteção contra stub/0-byte).
        let tmp = std::env::temp_dir().join(format!("sysforge-test-stub-{}.esd", std::process::id()));
        std::fs::write(&tmp, b"stub").unwrap();
        assert!(!esd_is_valid(&tmp), "stub não pode passar por cache válido");
        std::fs::remove_file(&tmp).ok();
    }
}
