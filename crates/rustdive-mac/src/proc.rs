//! Prozessidentitaet: welche Instanz ist gemeint, nicht nur welche Nummer.
//!
//! Eine pid allein identifiziert keinen Prozess. macOS vergibt Nummern wieder,
//! und ein Griff auf die alte Nummer landet dann in einem fremden Programm —
//! mit Bedienungshilfen-Rechten, die fuer ein anderes gedacht waren. Das ist
//! derselbe Fehler wie ein festgehaltener AX-Griff, der auf ein anderes Element
//! zeigt, nur eine Ebene hoeher: dort war es das Element, hier der Prozess.
//!
//! Die Startzeit schliesst die Luecke. Sie ist je Prozessinstanz eindeutig und
//! wird nicht wiederverwendet.
//!
//! Die Zahlen unten sind nicht gewaehlt, sondern vom Compiler abgefragt:
//! `sizeof(struct proc_bsdinfo) == 136`, `offsetof(pbi_start_tvsec) == 120`,
//! `offsetof(pbi_start_tvusec) == 128`. Der Aufruf liefert genau 136 zurueck.
//! Aendert Apple das Layout, faellt es sofort auf: dann ist die Rueckgabe
//! nicht mehr 136, und diese Funktion antwortet `None` statt zu raten.

use std::ffi::c_void;

/// `PROC_PIDTBSDINFO` aus libproc.h: die BSD-Informationen eines Prozesses.
const PROC_PIDTBSDINFO: i32 = 3;

/// `sizeof(struct proc_bsdinfo)`.
const BSDINFO_SIZE: usize = 136;

/// `offsetof(struct proc_bsdinfo, pbi_start_tvsec)`.
const OFF_START_SEC: usize = 120;

/// `offsetof(struct proc_bsdinfo, pbi_start_tvusec)`.
const OFF_START_USEC: usize = 128;

unsafe extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, size: i32) -> i32;
}

/// Startzeit eines Prozesses als (Sekunden, Mikrosekunden).
///
/// `None` heisst: den Prozess gibt es nicht, oder er antwortet nicht so, wie
/// dieses System es erwartet. Beides ist ein Grund, einen Griff zu verwerfen —
/// nicht, ihn weiterzuverwenden.
pub fn start_time(pid: i32) -> Option<(u64, u64)> {
    if pid <= 0 {
        return None;
    }
    let mut buf = [0u8; BSDINFO_SIZE];
    // SAFETY: `buf` ist genau so gross, wie der Aufruf es erwartet, und lebt
    // ueber den Aufruf hinaus. `proc_pidinfo` schreibt hoechstens `size` Bytes.
    let n = unsafe {
        proc_pidinfo(
            pid,
            PROC_PIDTBSDINFO,
            0,
            buf.as_mut_ptr().cast::<c_void>(),
            BSDINFO_SIZE as i32,
        )
    };
    if n != BSDINFO_SIZE as i32 {
        return None;
    }
    let sec = u64::from_le_bytes(buf[OFF_START_SEC..OFF_START_SEC + 8].try_into().ok()?);
    let usec = u64::from_le_bytes(buf[OFF_START_USEC..OFF_START_USEC + 8].try_into().ok()?);
    Some((sec, usec))
}

/// Laeuft unter dieser Nummer noch dieselbe Instanz?
///
/// Der einzige Aufruf, den die Aufrufer brauchen: sie merken sich die Startzeit
/// beim Anhaengen und fragen hier nach, ob sie noch gilt.
pub fn is_same_instance(pid: i32, start: (u64, u64)) -> bool {
    start_time(pid) == Some(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eigener_prozess_hat_eine_startzeit() {
        let pid = std::process::id() as i32;
        let t = start_time(pid);
        assert!(t.is_some(), "die eigene Startzeit muss lesbar sein");
        let (sec, usec) = t.unwrap();
        assert!(
            sec > 1_000_000_000,
            "Sekunden seit 1970, nicht Uptime: {sec}"
        );
        assert!(
            usec < 1_000_000,
            "Mikrosekunden liegen unter einer Sekunde: {usec}"
        );
    }

    #[test]
    fn die_startzeit_ist_stabil() {
        // Zwei Abfragen hintereinander muessen dasselbe liefern, sonst taugt
        // der Wert nicht als Identitaet.
        let pid = std::process::id() as i32;
        let a = start_time(pid);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let b = start_time(pid);
        assert_eq!(a, b);
    }

    #[test]
    fn fremde_instanz_ist_nicht_dieselbe() {
        let pid = std::process::id() as i32;
        let echt = start_time(pid).expect("eigene Startzeit");
        assert!(is_same_instance(pid, echt));
        // Eine Sekunde daneben ist eine andere Instanz — genau der Fall, den
        // eine wiederbenutzte pid erzeugt.
        let falsch = (echt.0 + 1, echt.1);
        assert!(!is_same_instance(pid, falsch));
    }

    #[test]
    fn toter_prozess_hat_keine_startzeit() {
        // Eine Nummer, die es nicht gibt. macOS liefert dann 0 Bytes zurueck.
        assert!(start_time(999_999).is_none());
    }

    #[test]
    fn ungueltige_nummern_werden_nicht_abgefragt() {
        assert!(start_time(0).is_none());
        assert!(start_time(-1).is_none());
        assert!(!is_same_instance(0, (0, 0)));
    }
}
