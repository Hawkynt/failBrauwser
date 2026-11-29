//! One file system written by this machine's own storage engine rather than by `format`: the WMI
//! `MSFT_Volume::Format` method, reached only from the privileged run (README: the engine paragraph of
//! *Formatting a volume*). The engine is a Windows interface, not a program, so this starts nothing —
//! the elevated self asks it directly. What the method is handed is decided by the pure
//! [`method_arguments`] below, which tests hold to the closed set; the COM walk after it names no
//! parameter that list does not fill, and the engine's own refusal words come back as the error, so the
//! result window quotes the machine rather than a guess of ours.

use windows::core::{BSTR, HRESULT, PCWSTR};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, EOAC_NONE, CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, RPC_C_IMP_LEVEL_IMPERSONATE, RPC_C_AUTHN_LEVEL_CALL};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::{VT_BSTR, VT_I4, VARIANT, VariantClear};
use windows::Win32::System::Wmi::{IWbemClassObject, IWbemContext, IWbemLocator, WbemLocator, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE, WBEM_S_TIMEDOUT};

/// One parameter of the engine method: the name it carries and the value it takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Argument {
    Text(String),
    Number(u32),
}

/// The whole parameter set the engine is asked with — the closed set of README. Quick is **not** in it:
/// the engine's own default is quick, and only a full initialization names itself (`Full`). The volume's
/// name never rides here either: it is written after the format, the way every FAT name is written here.
/// `Force` is absent by this feature's own rule, and so is every parameter of a file system that stays
/// with the tool.
pub fn method_arguments(fs_word: &str, allocation_unit: u32, full: bool, trim: bool) -> Vec<(&'static str, Argument)> {
    let mut arguments = vec![("FileSystem", Argument::Text(fs_word.to_string())), ("AllocationUnitSize", Argument::Number(allocation_unit))];
    if full {
        arguments.push(("Full", Argument::Number(1)));
    }
    if !trim {
        arguments.push(("NoTrim", Argument::Number(1)));
    }
    arguments
}

/// The query that finds the volume of one drive letter in the storage namespace. The class names the
/// letter **alone** — asked here on 2026-11-24, `DriveLetter = 'F:'` answers that there is no such
/// comparison while `'F'` returns the row; the trailing colon belongs to the shell's display, not to WMI.
fn volume_query(letter: char) -> String {
    format!("SELECT * FROM MSFT_Volume WHERE DriveLetter = '{}'", letter.to_ascii_uppercase())
}

/// Formats `letter` through the engine. `fs_word` is FAT32 — the engine half of this feature carries
/// nothing else — and the arguments come from [`method_arguments`].
pub fn format_volume(letter: char, fs_word: &str, allocation_unit: u32, full: bool, trim: bool) -> Result<String, String> {
    if fs_word != "FAT32" {
        return Err(format!("the storage engine half of this feature writes FAT32 and not {fs_word}."));
    }
    let apartment = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let answer = ask_engine(letter, fs_word, allocation_unit, full, trim);
    if apartment {
        unsafe { CoUninitialize() };
    }
    answer
}

fn ask_engine(letter: char, fs_word: &str, allocation_unit: u32, full: bool, trim: bool) -> Result<String, String> {
    let locator: IWbemLocator = unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }.map_err(|e| format!("this machine's storage interface would not open: {e}"))?;
    let services = unsafe {
        // Measured here on 2026-11-24: this machine's refusal of the walk never turned on the locale —
        // empty and `MS_409` answered identically once the blanket rode, and both were refused without it.
        locator.ConnectServer(&BSTR::from("root\\Microsoft\\Windows\\Storage"), &BSTR::new(), &BSTR::new(), &BSTR::new(), 0, &BSTR::new(), None::<&IWbemContext>)
    }
    .map_err(|e| format!("this machine's storage namespace would not answer: {e}"))?;
    // The client's identity has to ride the proxy: a raw WMI client that never sets the proxy blanket
    // carries no impersonation level, and the provider host reads that as an anonymous caller —
    // measured here on 2026-11-24 as its refusal 0x80041003 of the walk, while every client that sets
    // the blanket (every shell tool) got the row from the very same query. Call-level authentication,
    // impersonate level — the shape the shell tools use.
    set_blanket(&services)?;
    // The flags the shape of this call always had. Measured here on 2026-11-24: this machine's refusal
    // (0x80041003) of the walk turned on the proxy blanket above and on nothing else — the same walk was
    // refused with forward-only and without it, under both apartments, and answered with both once the
    // blanket rode.
    let found = unsafe {
        services.ExecQuery(&BSTR::from("WQL"), &BSTR::from(volume_query(letter)), WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None::<&IWbemContext>)
    }
    .map_err(|e| format!("the storage engine refused its own volume query: {e}"))?;
    set_blanket(&found)?;
    let mut picked = [None];
    let mut fetched = 0u32;
    // A bounded wait, measured necessity: an answered provider host returned its refusal of this very
    // query on this machine, while a stuck one leaves `WBEM_INFINITE` waiting forever for the refusal.
    let got = unsafe { found.Next(30_000, &mut picked, &mut fetched as *mut u32) };
    let failure = next_failure(got.0);
    let Some(volume) = (failure.is_none() && fetched == 1).then(|| picked[0].take()).flatten() else {
        return Err(fetch_words(failure.as_deref(), letter));
    };
    let path = instance_path(&volume)?;
    // The Format signature comes from the CLASS, not from the volume row: measured here on 2026-11-25
    // with a read-only probe (no Format call) at D: and F: alike, this machine's provider host answers
    // `GetMethod` on the instance — on the walked one and on a freshly re-fetched one alike — with its
    // method-not-supported refusal 0x8004101E, while the class object carries the method and its
    // out-parameters. (The round of 2026-11-24 read the method off the instance successfully — the
    // shared provider host admits it or refuses it depending on its own state, which is why a raw
    // client asks the one place that answered on every round.) The call itself stays addressed at the
    // volume's own path; only the parameter shape is taken from the class.
    let mut class_object: Option<IWbemClassObject> = None;
    unsafe { services.GetObject(&BSTR::from("MSFT_Volume"), WBEM_GENERIC_FLAG_TYPE(0), None::<&IWbemContext>, Some(&mut class_object as *mut Option<IWbemClassObject>), None) }.map_err(|e| format!("the storage engine would not show its own volume class: {e}"))?;
    let class_object = class_object.ok_or_else(|| "the storage engine's volume class answers no object".to_string())?;
    let mut signature: Option<IWbemClassObject> = None;
    let name = wide("Format");
    unsafe { class_object.GetMethod(PCWSTR(name.as_ptr()), 0, &mut signature as *mut Option<IWbemClassObject>, core::ptr::null_mut()) }.map_err(|e| format!("the storage engine's volume class names no Format method: {e}"))?;
    let signature = signature.ok_or_else(|| "the Format method of this volume answers no parameter shape".to_string())?;
    let arguments = unsafe { signature.SpawnInstance(0) }.map_err(|e| format!("the Format method of this volume would not take parameters: {e}"))?;
    for (name, argument) in method_arguments(fs_word, allocation_unit, full, trim) {
        put(&arguments, name, &argument)?;
    }
    let mut out = None;
    let method = BSTR::from("Format");
    let call = unsafe { services.ExecMethod(&path, &method, WBEM_GENERIC_FLAG_TYPE(0), None::<&IWbemContext>, &arguments, Some(&mut out as *mut Option<IWbemClassObject>), None) };
    match call {
        Ok(()) => Ok(format!("The storage engine wrote {} as {fs_word} with {allocation_unit}-byte allocation units.", letter.to_ascii_uppercase())),
        Err(e) => Err(refused_words(out.as_ref(), &e.to_string())),
    }
}

/// The instance path the method call is addressed at.
fn instance_path(volume: &IWbemClassObject) -> Result<BSTR, String> {
    let name = wide("__PATH");
    let mut value = VARIANT::default();
    let read = unsafe { volume.Get(PCWSTR(name.as_ptr()), 0, &mut value as *mut VARIANT, None, None) };
    let path = read.is_ok().then(|| text(&value)).flatten();
    unsafe { let _ = VariantClear(&mut value as *mut VARIANT); };
    path.map(BSTR::from).ok_or_else(|| "this volume names no path to the storage engine.".into())
}

fn put(target: &IWbemClassObject, name: &str, argument: &Argument) -> Result<(), String> {
    let name = wide(name);
    let mut value = VARIANT::default();
    unsafe {
        match argument {
            Argument::Text(text) => {
                (*value.Anonymous.Anonymous).vt = VT_BSTR;
                (*value.Anonymous.Anonymous).Anonymous.bstrVal = core::mem::ManuallyDrop::new(BSTR::from(text));
            }
            Argument::Number(number) => {
                (*value.Anonymous.Anonymous).vt = VT_I4;
                (*value.Anonymous.Anonymous).Anonymous.lVal = *number as i32;
            }
        }
    }
    let written = unsafe { target.Put(PCWSTR(name.as_ptr()), 0, &value as *const VARIANT, 0) };
    unsafe { let _ = VariantClear(&mut value as *mut VARIANT); };
    written.map_err(|e| format!("the Format method of this volume refused the name {name:?}: {e}"))
}

/// The proxy blanket every shell tool carries and a raw client must set itself: call-level authentication
/// on the machine's own account, and the client's identity handed on as impersonation level. Without it
/// the provider host reads the caller as anonymous — measured here on 2026-11-24 as its refusal
/// (0x80041003) of a query every blanket-carrying client answered in the same minute.
fn set_blanket<P>(proxy: P) -> Result<(), String>
where
    P: windows::core::Param<windows::core::IUnknown>,
{
    unsafe { CoSetProxyBlanket(proxy, RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE, PCWSTR::null(), RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE) }.map_err(|e| format!("the machine's storage interface would not carry this program's identity: {e}"))
}

/// What one bounded step of the walk answered: `WBEM_S_TIMEDOUT` is named as a timeout, a
/// failure-severity code is turned into the machine's own error words, and success-severity codes with
/// no row left are left to [`fetch_words`] — which may honestly call the letter absent.
fn next_failure(code: i32) -> Option<String> {
    if code == WBEM_S_TIMEDOUT.0 {
        return Some("it did not answer within 30 seconds — the machine's storage service may need its provider host restarted".into());
    }
    ((code as u32) & 0x8000_0000 != 0).then(|| windows::core::Error::from(HRESULT(code)).to_string())
}

/// The two ways the volume walk comes back without a volume: the machine refused the walk itself — told in
/// its own words, because a forward-only enumerator reports a bad query only when it is walked — or the
/// letter truly names nothing. Only the second may call the volume absent.
fn fetch_words(failure: Option<&str>, letter: char) -> String {
    let letter = letter.to_ascii_uppercase();
    match failure {
        Some(code) => format!("the storage engine refused its own volume query at {letter}: {code}"),
        None => format!("the storage engine names no volume at {letter}:"),
    }
}

/// The engine's refusal is told in its own words: the out-parameters it answers with carry `ErrorCode` and
/// `ErrorDescription` beside the call's own failure, and both are quoted rather than dressed up.
fn refused_words(out: Option<&IWbemClassObject>, call: &str) -> String {
    let Some(out) = out else { return format!("the storage engine refused the format: {call}") };
    let code = read(out, "ErrorCode");
    let description = read(out, "ErrorDescription");
    match (code, description) {
        (Some(code), Some(description)) => format!("the storage engine refused the format: {description} (code {code})"),
        (Some(code), None) => format!("the storage engine refused the format, code {code}: {call}"),
        (None, Some(description)) => format!("the storage engine refused the format: {description}"),
        (None, None) => format!("the storage engine refused the format: {call}"),
    }
}

fn read(object: &IWbemClassObject, name: &str) -> Option<String> {
    let name = wide(name);
    let mut value = VARIANT::default();
    let read = unsafe { object.Get(PCWSTR(name.as_ptr()), 0, &mut value as *mut VARIANT, None, None) };
    let answer = read.is_ok().then(|| text(&value)).flatten();
    unsafe { let _ = VariantClear(&mut value as *mut VARIANT); };
    answer
}

/// The two shapes this module reads back: the engine's words and its numbers.
fn text(value: &VARIANT) -> Option<String> {
    unsafe {
        match value.Anonymous.Anonymous.vt {
            VT_BSTR => Some(value.Anonymous.Anonymous.Anonymous.bstrVal.to_string()),
            VT_I4 => Some(value.Anonymous.Anonymous.Anonymous.lVal.to_string()),
            _ => None,
        }
    }
}

/// A name as the bindings ask for one: the vector outlives every call made with the borrow.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(core::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_is_asked_with_the_closed_set_and_nothing_else() {
        let asked = method_arguments("FAT32", 8192, false, true);
        assert_eq!(asked, vec![("FileSystem", Argument::Text("FAT32".into())), ("AllocationUnitSize", Argument::Number(8192))], "quick is the engine's own default and the name travels after the format");
        let asked = method_arguments("FAT32", 8192, true, false);
        assert!(asked.iter().any(|(name, _)| *name == "Full"), "a full initialization names itself");
        assert!(asked.iter().any(|(name, _)| *name == "NoTrim"));
        for forbidden in ["Force", "FileSystemLabel", "RunAsJob", "Compress", "SetIntegrityStreams", "ShortFileNameSupport", "UseLargeFRS", "DevDrive", "IsDAX"] {
            assert!(!asked.iter().any(|(name, _)| *name == forbidden), "{forbidden} never rides to the engine");
        }
    }

    /// Measured on 2026-11-24 against this machine's own namespace: `Get-CimInstance MSFT_Volume
    /// -Filter "DriveLetter='F:'"` answers *the property is invalid* (0x80041031) while `'F'` returns the
    /// row — the class stores the letter alone, and the colon is a display habit of the shell.
    #[test]
    fn the_query_asks_the_volume_of_the_letter_alone() {
        assert_eq!(volume_query('f'), "SELECT * FROM MSFT_Volume WHERE DriveLetter = 'F'");
    }

    /// A forward-only enumerator reports a refused query **late** — on the walk, not on the call — and an
    /// earlier shape of this code folded that refusal into *no volume at that letter*. Measured against
    /// this machine on 2026-11-24, the two causes answer differently, and the window must quote whichever
    /// one spoke.
    #[test]
    fn the_empty_walk_names_whichever_half_of_the_walk_actually_failed() {
        assert_eq!(fetch_words(None, 'f'), "the storage engine names no volume at F:");
        let said = fetch_words(Some("Invalid query (0x80041010)"), 'f');
        assert!(said.contains("Invalid query (0x80041010)"), "the machine's own words ride along: {said}");
        assert!(!said.contains("names no volume"), "a refused query is never dressed as an absent volume: {said}");
    }

    /// A provider host that stopped answering was measured on this machine on 2026-11-24: the walk hung
    /// forever under `WBEM_INFINITE` and with it the whole act. The answer is a bounded wait whose
    /// timeout is named — never the success-severity code `WBEM_S_TIMEDOUT` falling through to *no volume
    /// at that letter*, and never an infinite wait.
    #[test]
    fn a_walk_that_never_answers_is_named_and_not_taken_for_an_absent_volume() {
        assert!(next_failure(WBEM_S_TIMEDOUT.0).is_some_and(|said| said.contains("30 seconds")));
        assert_eq!(next_failure(0), None);
        let said = next_failure(-2147217405i32).unwrap(); // 0x80041003 access denied
        assert!(said.contains("0x80041003"), "the machine's own code rides along: {said}");
    }

    #[test]
    fn the_engine_half_refuses_every_file_system_that_stays_with_the_tool() {
        assert!(format_volume('f', "NTFS", 8192, false, true).is_err());
        assert!(format_volume('f', "exFAT", 8192, false, true).is_err());
    }
}
