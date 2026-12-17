//! Instalação do Windows: checklist de pré-requisitos com sondagem REAL,
//! geração de autounattend.xml e detecção de mídia (Ventoy/USB).
//!
//! HONESTIDADE DA FASE: o SYSFORGE automatiza tudo ATÉ o reboot — mídia pronta,
//! unattend no lugar, BootNext armado. Após o reboot, quem executa é o
//! instalador do Windows (com nossas respostas). Nada é fingido.

pub mod checklist;
pub mod diskboot;
pub mod partmethod;
pub mod resizeusb;
pub mod liveboot;
pub mod smallusb;
pub mod media;
pub mod unattend;

pub use checklist::{run_checklist, ChecklistItem, ItemStatus, WindowsChecklist};
pub use diskboot::{readiness, prepare, arm_grub_next_boot, revert, DiskBootReadiness};
pub use partmethod::{largest_gap, plan as partition_plan, prepare as partition_prepare, arm_boot_entry as partition_arm_boot, MIN_GAP_BYTES, prevention_note};
pub use resizeusb::{find_gparted_iso, write_stick as gparted_write_stick, GPARTED_DOWNLOAD_URL};
pub use liveboot::{prepare as grub_live_prepare, revert as grub_live_revert, ENTRY_TITLE as GRUB_LIVE_TITLE};
pub use smallusb::{build as small_usb_build, plan as small_usb_plan, EDITIONS as SMALL_USB_EDITIONS, deps_ok as small_usb_deps};
pub use media::{list_removable_media, copy_with_progress, RemovableMedia};
pub use unattend::{generate_autounattend, UnattendConfig};
