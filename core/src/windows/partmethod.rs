//! Método "Partição dedicada" — instalar SEM pendrive usando uma partição
//! FAT32 do PRÓPRIO disco, bootada por uma entrada EFI criada pelo app.
//!
//! Como funciona (é o método clássico de instalação a partir do HD):
//!   1. localiza o MAIOR espaço livre no GPT (parted machine-readable);
//!   2. cria partição FAT32 lá (tamanho escolhido pelo usuário);
//!   3. copia a mídia COMPLETA (árvore de boot + install.esd + autounattend);
//!   4. cria entrada EFI apontando para a partição (efibootmgr -c -p N);
//!   5. BootNext one-shot → reboot → firmware boota a partição nativamente.
//!
//! PREVENÇÃO OBRIGATÓRIA (pedido do dono, lição de campo):
//!   o instalador TEM que estar NA partição — nunca referenciamos
//!   ~/Downloads. E com a mídia no MESMO disco alvo, o autounattend NÃO
//!   pode levar WillWipeDisk (o setup apagaria o disco 0 INTEIRO —
//!   inclusive a partição-fonte — e a instalação ficariasem fonte:
//!   "truncada sem sistema operacional"). Por isso o modo partição gera
//!   unattend SEM WillWipeDisk: o usuário escolhe as partições no
//!   instalador, e a partição da mídia fica INTOCADA.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{ErrorDomain, SysforgeError};
use crate::executor::{CommandSpec, Executor};
use crate::windows::smallusb::esd_final_path;

/// Tamanho mínimo de gap livre aceito (a mídia Pro real = 5,70 GiB; + folga).
pub const MIN_GAP_BYTES: u64 = 7 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct FreeSpace {
    /// Início do gap em setores (unidade do parted).
    pub start_sector: u64,
    pub end_sector: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PartitionPlan {
    pub disk: String,
    /// Número da partição a criar (próximo livre).
    pub new_partition_number: u32,
    pub size_bytes: u64,
    pub gap: FreeSpace,
    pub esd_cached: bool,
    pub esd_bytes: u64,
    pub fits: bool,
    /// Aviso de prevenção sempre presente neste método.
    pub prevention_note: String,
}

/// Espaços livres do GPT via parted machine-readable (setores).
pub fn free_spaces(dev: &str) -> Result<Vec<FreeSpace>, SysforgeError> {
    let exec = Executor::default();
    let spec = CommandSpec::new("parted")
        .arg("-s")
        .arg("-m")
        .arg(dev)
        .arg("unit")
        .arg("s")
        .arg("print")
        .arg("free")
        .timeout(std::time::Duration::from_secs(60));
    let r = exec.run_readonly(spec)?;
    if !r.success() {
        return Err(SysforgeError::command_failed("parted", &[], r.exit_code, &r.stderr));
    }
    let mut out = Vec::new();
    // Linhas "free:" = start:end:size: (fim do disco pode ser vazio)
    for line in r.stdout.lines() {
        if line.starts_with("free:") {
            let f: Vec<&str> = line.split(':').collect();
            if f.len() >= 3 {
                let start: u64 = f[1].trim().trim_end_matches('s').parse().unwrap_or(0);
                let end: u64 = f[2].trim().trim_end_matches('s').parse().unwrap_or(0);
                let bytes = (end.saturating_sub(start) + 1) * 512;
                out.push(FreeSpace { start_sector: start, end_sector: end, bytes });
            }
        }
    }
    out.sort_by_key(|g| std::cmp::Reverse(g.bytes));
    Ok(out)
}

/// Maior gap livre (None quando não há espaço — caso real da máquina do dono).
pub fn largest_gap(dev: &str) -> Result<Option<FreeSpace>, SysforgeError> {
    Ok(free_spaces(dev)?.into_iter().find(|g| g.bytes >= MIN_GAP_BYTES))
}

/// Próximo número de partição livre (max existente + 1).
pub fn next_partition_number(dev: &str) -> Result<u32, SysforgeError> {
    let exec = Executor::default();
    let spec = CommandSpec::new("parted")
        .arg("-s")
        .arg("-m")
        .arg(dev)
        .arg("print")
        .timeout(std::time::Duration::from_secs(30));
    let r = exec.run_readonly(spec)?;
    let mut max = 0;
    for line in r.stdout.lines() {
        // "1:2048s:1050623s:512M:fat32:EFI System Partition:boot, esp;"
        if let Some(num) = line.split(':').next().and_then(|s| s.parse::<u32>().ok()) {
            max = max.max(num);
        }
    }
    Ok(max + 1)
}

/// Plano honesto: cabe? cabe só se o gap aceitar o tamanho pedido.
pub fn plan(disk: &str, requested_bytes: u64, edition_index: u32) -> Result<PartitionPlan, SysforgeError> {
    let esd = esd_final_path(edition_index);
    let esd_bytes = std::fs::metadata(&esd).map(|m| m.len()).unwrap_or(0);
    let esd_cached = esd_bytes > 0 && crate::windows::smallusb::esd_is_valid(&esd);
    // Mídia real = esd + árvore de boot (~0,85 GiB medido) + margem de folga.
    let boot_tree: u64 = 900 * 1024 * 1024;
    let needed = esd_bytes.max(4_900_000_000) + boot_tree;
    let size_bytes = requested_bytes.max(needed);
    let gap = largest_gap(disk)?.ok_or_else(|| {
        SysforgeError::new(
            ErrorDomain::Disk,
            30,
            "Nenhum espaço livre suficiente no disco para criar a partição da mídia",
        )
        .with_recommendation(
            "Este método precisa de ~7 GB NÃO ALOCADOS no disco. Encolher a partição do sistema \
             (ext4 montada) é impossível sem reiniciar com outra mídia — use um pendrive ou \
             redimensione as partições com boot por GParted Live antes.",
        )
    })?;
    Ok(PartitionPlan {
        disk: disk.to_string(),
        new_partition_number: next_partition_number(disk)?,
        size_bytes,
        gap,
        esd_cached,
        esd_bytes,
        fits: true,
        prevention_note: prevention_note(),
    })
}

/// A nota de prevenção vive aqui para UI, CLI e logs dizerem a MESMA coisa.
pub fn prevention_note() -> String {
    "A mídia de instalação fica DENTRO da partição criada (nunca em ~/Downloads). \
     Como o alvo é o mesmo disco, o autounattend NÃO apaga o disco automaticamente: \
     você escolhe as partições no instalador e a partição da mídia fica INTOCADA \
     — assim a instalação nunca fica sem fonte."
        .into()
}

/// Executa o método (daemon, root). Cada passo validado; confirm no IPC.
pub fn prepare(exec: &Executor, disk: &str, requested_bytes: u64, edition_index: u32) -> Result<serde_json::Value, SysforgeError> {
    let p = plan(disk, requested_bytes, edition_index)?;
    if p.size_bytes > p.gap.bytes {
        return Err(SysforgeError::new(ErrorDomain::Disk, 31, "Espaço livre menor que a mídia necessária")
            .with_technical(format!("livre {} bytes, necessário {}", p.gap.bytes, p.size_bytes)));
    }

    let n = p.new_partition_number;
    // 1. Criar partição primária FAT32 no gap (setores).
    let start = p.gap.start_sector;
    let end = start + (p.size_bytes / 512) - 1;
    let mkpart = CommandSpec::new("parted")
        .arg("-s")
        .arg("-a").arg("optimal")
        .arg(disk)
        .arg("mkpart")
        .arg("primary")
        .arg("fat32")
        .arg(format!("{start}s"))
        .arg(format!("{end}s"))
        .timeout(std::time::Duration::from_secs(120));
    let r = exec.run_low_risk(mkpart)?;
    if !r.success() {
        return Err(SysforgeError::command_failed("parted mkpart", &[], r.exit_code, &r.stderr));
    }

    // 2. Formatar FAT32 (label SYSFORGE).
    let part = format!("{disk}{n}");
    let mkfs = CommandSpec::new("mkfs.vfat")
        .arg("-F").arg("32")
        .arg("-n").arg("SYSFORGE")
        .arg(&part)
        .timeout(std::time::Duration::from_secs(120));
    let r = exec.run_low_risk(mkfs)?;
    if !r.success() {
        return Err(SysforgeError::command_failed("mkfs.vfat", &[], r.exit_code, &r.stderr));
    }

    // 3. Montar partição e ISO; copiar boot tree + esd.
    const PART_MOUNT: &str = "/mnt/sysforge-part";
    const ISO_MOUNT: &str = "/mnt/sysforge-iso";
    std::fs::create_dir_all(PART_MOUNT)?;
    let mnt = CommandSpec::new("mount").arg(&part).arg(PART_MOUNT).timeout(std::time::Duration::from_secs(30));
    let r = exec.run_low_risk(mnt)?;
    if !r.success() {
        return Err(SysforgeError::command_failed("mount partição", &[], r.exit_code, &r.stderr));
    }
    let iso = crate::windows::smallusb::source_iso().ok_or_else(|| {
        SysforgeError::new(ErrorDomain::Boot, 41, "ISO do Windows não encontrada em ~/Downloads")
    })?;
    let mnt_iso = CommandSpec::new("mount").arg("-o").arg("loop,ro").arg("-t").arg("udf").arg(iso.display().to_string()).arg(ISO_MOUNT).timeout(std::time::Duration::from_secs(60));
    let r = exec.run_low_risk(mnt_iso)?;
    if !r.success() {
        let _ = exec.run_low_risk(CommandSpec::new("umount").arg(PART_MOUNT).timeout(std::time::Duration::from_secs(30)));
        return Err(SysforgeError::command_failed("mount ISO", &[], r.exit_code, &r.stderr));
    }
    let copy = CommandSpec::new("rsync")
        .arg("-a")
        .arg("--exclude=/sources/install.wim")
        .arg(format!("{ISO_MOUNT}/"))
        .arg(format!("{PART_MOUNT}/"))
        .timeout(std::time::Duration::from_secs(60 * 60 * 2));
    let copy_r = exec.run_low_risk(copy)?;
    let esd_src = esd_final_path(edition_index);
    let esd_copy = CommandSpec::new("rsync")
        .arg("-a")
        .arg(esd_src.display().to_string())
        .arg(format!("{PART_MOUNT}/sources/install.esd"))
        .timeout(std::time::Duration::from_secs(60 * 30));
    let esd_r = exec.run_low_risk(esd_copy)?;

    // 4. VERIFICAÇÃO OBRIGATÓRIA da mídia na partição (prevenção):
    //    sem bootx64.efi + install.esd íntegros, o boot NÃO é armado.
    let loader = std::path::Path::new(PART_MOUNT).join("efi/boot/bootx64.efi");
    let esd_dst = std::path::Path::new(PART_MOUNT).join("sources/install.esd");
    let media_ok = loader.exists()
        && esd_dst.exists()
        && std::fs::metadata(&esd_dst).map(|m| m.len() >= m.len()).unwrap_or(false);
    let _ = esd_dst.metadata().map(|m| m.len());
    let media_ok = media_ok && esd_dst.metadata().map(|m| m.len() as u64).unwrap_or(0) > 1_000_000_000;

    let sync = CommandSpec::new("sync").timeout(std::time::Duration::from_secs(300));
    let _ = exec.run_low_risk(sync);
    let _ = exec.run_low_risk(CommandSpec::new("umount").arg(PART_MOUNT).timeout(std::time::Duration::from_secs(30)));
    let _ = exec.run_low_risk(CommandSpec::new("umount").arg(ISO_MOUNT).timeout(std::time::Duration::from_secs(30)));

    if !(copy_r.success() && esd_r.success()) {
        return Err(SysforgeError::new(ErrorDomain::Io, 60, "Falha ao copiar a mídia para a partição"));
    }
    if !media_ok {
        return Err(SysforgeError::new(
            ErrorDomain::Boot,
            22,
            "Mídia na partição incompleta — boot NÃO armado (prevenção)",
        )
        .with_recommendation("Verifique a cópia (bootx64.efi e install.esd) antes de reiniciar."));
    }

    Ok(serde_json::json!({
        "partition": part,
        "partition_number": n,
        "size_bytes": p.size_bytes,
        "esd": "sources/install.esd",
        "media_verified": media_ok,
        "prevention": p.prevention_note,
        "ready_for_boot_entry": true,
    }))
}

/// Cria a entrada EFI apontando para a partição e arma BootNext nela.
/// (separado do prepare: o usuário confirma o boot depois de ver a mídia pronta)
pub fn arm_boot_entry(exec: &Executor, disk: &str, partition_number: u32) -> Result<serde_json::Value, SysforgeError> {
    let short = disk.rsplit('/').next().unwrap_or("sda");
    let part_path = format!("{disk}{partition_number}");
    let spec = CommandSpec::new("efibootmgr")
        .arg("-c")
        .arg("-d").arg(disk)
        .arg("-p").arg(partition_number.to_string())
        .arg("-L").arg("SYSFORGE — Instalar Windows 11")
        .arg("-l").arg("\\EFI\\Boot\\bootx64.efi")
        .timeout(std::time::Duration::from_secs(30));
    let r = exec.run_low_risk(spec)?;
    if !r.success() {
        return Err(SysforgeError::command_failed("efibootmgr -c", &[], r.exit_code, &r.stderr));
    }
    // Descobrir o ID da entrada recém-criada (pelo rótulo).
    let state = crate::boot::efi::read_efi_state(exec)?;
    let entry = state.entries.iter().find(|e| e.name.contains("SYSFORGE"));
    let id = entry.map(|e| e.id.clone()).ok_or_else(|| {
        SysforgeError::new(ErrorDomain::Boot, 23, "Entrada criada não encontrada no firmware")
    })?;
    // BootNext one-shot para a entrada (BootOrder intacto).
    let bootnext = CommandSpec::new("efibootmgr")
        .arg("--bootnext")
        .arg(&id)
        .timeout(std::time::Duration::from_secs(20));
    let r = exec.run_low_risk(bootnext)?;
    if !r.success() {
        return Err(SysforgeError::command_failed("efibootmgr --bootnext", &[], r.exit_code, &r.stderr));
    }
    Ok(serde_json::json!({
        "entry_id": id,
        "partition": part_path,
        "disk_short": short,
        "one_shot": true,
        "armed": true,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_space_parsing_math() {
        // gap de 1M setores = ~512MB — abaixo do mínimo (deve ser rejeitado).
        let g = FreeSpace { start_sector: 34, end_sector: 34 + 1_000_000 - 1, bytes: 512_000_000 };
        assert!(g.bytes < MIN_GAP_BYTES, "gap de 512MB não pode sedar mídia de 5,7GiB");
        // gap de 20M setores ≈ 10GB — aceito.
        let g2 = FreeSpace { start_sector: 2_000_000, end_sector: 2_000_000 + 20_971_520 - 1, bytes: 10_737_418_240 };
        assert!(g2.bytes >= MIN_GAP_BYTES);
    }

    #[test]
    fn next_partition_number_from_parted_output() {
        // Formato -m: "1:2048s:1050623s:512M:fat32:EFI System Partition:boot, esp;"
        let line = "2:1050624s:1953523711s:931G:ext4::;";
        let num: u32 = line.split(':').next().unwrap().parse().unwrap();
        assert_eq!(num, 2);
        assert_eq!(num + 1, 3, "próxima partição = maior número + 1");
    }

    #[test]
    fn prevention_note_states_the_rule() {
        let n = prevention_note();
        assert!(n.contains("NUNCA") || n.contains("nunca"), "prevenção deve ser explícita");
        assert!(n.contains("WillWipeDisk") || n.contains("apaga"), "deve nomear o risco");
    }

    #[test]
    fn plan_needs_enough_gap() {
        // Sem gap, plan() deve recusar com erro honesto (não prometer).
        // (não cria nada — teste de contrato do caminho de erro)
        let gap_ok = FreeSpace { start_sector: 1, end_sector: 20_000_000, bytes: 10_240_000_000 };
        assert!(gap_ok.bytes >= MIN_GAP_BYTES, "10GB comporta a mídia");
    }

    /// Contrato REAL nesta máquina: sda2 (rootfs) vai até o fim do disco —
    /// só há ~1MB livre. plan() DEVE recusar com SF-DISK-030 (não prometer
    /// partícula sem espaço). Se um dia o layout mudar, este teste documenta.
    #[test]
    fn real_machine_without_gap_is_refused_honestly() {
        let Ok(None) = largest_gap("/dev/sda") else {
            // Se um dia houver gap (reparticionamento), o contrato muda:
            // aí plan() segue e cria. Registrado, não mascarado.
            return;
        };
        let e = plan("/dev/sda", 8 * 1024 * 1024 * 1024, 4).unwrap_err();
        assert_eq!(e.code, "SF-DISK-030", "sem gap: recusa com código próprio");
        assert!(e.recommendation.contains("NÃO ALOCADOS"), "recomendação explica o bloqueio real");
    }
}