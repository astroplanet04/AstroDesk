//! Modalità servizio di Windows: finestre UAC, schermata di blocco, Ctrl+Alt+Canc e accesso
//! prima del login.
//!
//! Il servizio (LocalSystem, sessione 0) non vede lo schermo: tiene vivo un "agent", cioè lo
//! stesso exe con `--agent`, come SYSTEM nella sessione della console. L'agent parla con
//! l'interfaccia dell'utente attraverso una named pipe, con messaggi JSON a righe.

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use windows_service::service::*;
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::RemoteDesktop::*;
use windows_sys::Win32::System::StationsAndDesktops::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::IO::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const NAME: &str = "AstroDesk";
/// Argomento con cui il gestore dei servizi avvia l'exe.
pub const SERVICE_ARG: &str = "--service";
/// Argomento con cui il servizio avvia l'agent.
pub const AGENT_ARG: &str = "--agent";
const SYSTEM_SID: &str = "S-1-5-18";
const POLL: Duration = Duration::from_secs(2);

const SAS_EVENT: &str = r"Global\AstroDesk-SendSAS";
const SAS_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
const SAS_VALUE: &str = "SoftwareSASGeneration";
/// Qui resta il valore della policy trovato all'installazione (sparisce insieme al servizio).
const PARAMS_KEY: &str = r"SYSTEM\CurrentControlSet\Services\AstroDesk\Parameters";
const OLD_SAS: &str = "PreviousSAS";
const ABSENT: u32 = u32::MAX;

// ---- Utilità ----

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

unsafe fn from_wide(p: *const u16) -> String {
    let len = (0..).take_while(|&i| *p.add(i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// Prende possesso di un handle appena creato; nullo o -1 = errore dell'ultima chiamata.
unsafe fn own(h: HANDLE) -> io::Result<OwnedHandle> {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(OwnedHandle::from_raw_handle(h))
    }
}

fn check(ok: BOOL) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn new_event(manual: bool) -> io::Result<OwnedHandle> {
    unsafe { own(CreateEventW(null(), manual as BOOL, 0, null())) }
}

fn signal(event: &OwnedHandle) {
    unsafe { SetEvent(event.as_raw_handle()) };
}

fn signaled(h: &OwnedHandle) -> bool {
    unsafe { WaitForSingleObject(h.as_raw_handle(), 0) == WAIT_OBJECT_0 }
}

/// Mette tra virgolette un argomento secondo le regole di CommandLineToArgvW.
fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        return arg.into();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '"' {
            // le barre prima di una virgoletta vanno raddoppiate
            out.push_str(&"\\".repeat(slashes + 1));
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        out.push(c);
    }
    out.push_str(&"\\".repeat(slashes));
    out.push('"');
    out
}

fn arguments(args: &[&str]) -> String {
    args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

fn agent_command(exe: &Path) -> String {
    // l'exe sta sempre tra virgolette: un percorso non può contenerne
    format!("\"{}\" {AGENT_ARG}", exe.display())
}

fn current_exe() -> Result<std::path::PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("percorso del programma sconosciuto: {e}"))
}

// ---- Identità ----

fn process_token(access: u32) -> io::Result<OwnedHandle> {
    let mut token = null_mut();
    unsafe {
        check(OpenProcessToken(GetCurrentProcess(), access, &mut token))?;
        own(token)
    }
}

unsafe fn sid_text(sid: PSID) -> Option<String> {
    let mut text = null_mut();
    if ConvertSidToStringSidW(sid, &mut text) == 0 {
        return None;
    }
    let result = from_wide(text);
    LocalFree(text.cast());
    Some(result)
}

/// SID dell'utente di un token, come testo.
fn token_user(token: &OwnedHandle) -> Option<String> {
    // u64 per l'allineamento di TOKEN_USER; un SID occupa al massimo 68 byte
    let mut buf = [0u64; 32];
    let mut len = 0;
    unsafe {
        let size = std::mem::size_of_val(&buf) as u32;
        if GetTokenInformation(token.as_raw_handle(), TokenUser, buf.as_mut_ptr().cast(), size, &mut len) == 0
        {
            return None;
        }
        sid_text((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

/// True se il processo gira come LocalSystem.
pub fn running_as_system() -> bool {
    static SYSTEM: OnceLock<bool> = OnceLock::new();
    *SYSTEM.get_or_init(|| {
        process_token(TOKEN_QUERY).ok().and_then(|t| token_user(&t)).as_deref() == Some(SYSTEM_SID)
    })
}

/// True se il processo è stato avviato con `--agent`.
pub fn is_agent() -> bool {
    std::env::args_os().skip(1).any(|a| a == AGENT_ARG)
}

/// Da chiamare per prima cosa nell'agent: controlla di essere SYSTEM e lega la vita del
/// processo a quella del servizio, così un servizio caduto non lascia agent orfani.
pub fn agent_init() -> Result<(), String> {
    if !running_as_system() {
        return Err("l'agent può essere avviato solo dal servizio".into());
    }
    let parent = unsafe { own(OpenProcess(PROCESS_SYNCHRONIZE, 0, parent_pid().unwrap_or(0))) }
        .map_err(|e| format!("servizio non trovato: {e}"))?;
    thread::spawn(move || {
        unsafe { WaitForSingleObject(parent.as_raw_handle(), INFINITE) };
        std::process::exit(0);
    });
    Ok(())
}

fn parent_pid() -> Option<u32> {
    unsafe {
        let list = own(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)).ok()?;
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(list.as_raw_handle(), &mut entry);
        while ok != 0 {
            if entry.th32ProcessID == std::process::id() {
                return Some(entry.th32ParentProcessID);
            }
            ok = Process32NextW(list.as_raw_handle(), &mut entry);
        }
        None
    }
}

fn own_session() -> Option<u32> {
    let mut session = 0;
    (unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } != 0).then_some(session)
}

// ---- Installazione ----

fn explain(e: windows_service::Error) -> String {
    match e {
        windows_service::Error::Winapi(e) => match e.raw_os_error().map(|c| c as u32) {
            Some(ERROR_ACCESS_DENIED) => "servono i privilegi di amministratore".into(),
            Some(ERROR_SERVICE_MARKED_FOR_DELETE) => {
                "il servizio precedente è ancora in chiusura: chiudi Servizi e riprova".into()
            }
            _ => e.to_string(),
        },
        e => e.to_string(),
    }
}

fn has_code(e: &windows_service::Error, code: u32) -> bool {
    matches!(e, windows_service::Error::Winapi(e) if e.raw_os_error() == Some(code as i32))
}

/// None se il servizio non è installato.
fn open_service(access: ServiceAccess) -> Result<Option<Service>, String> {
    let manager =
        ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).map_err(explain)?;
    match manager.open_service(NAME, access) {
        Ok(s) => Ok(Some(s)),
        Err(e) if has_code(&e, ERROR_SERVICE_DOES_NOT_EXIST) => Ok(None),
        Err(e) => Err(explain(e)),
    }
}

pub fn is_installed() -> bool {
    matches!(open_service(ServiceAccess::QUERY_STATUS), Ok(Some(_)))
}

pub fn is_running() -> bool {
    matches!(open_service(ServiceAccess::QUERY_STATUS), Ok(Some(s))
        if s.query_status().is_ok_and(|s| s.current_state == ServiceState::Running))
}

fn wait_state(service: &Service, wanted: ServiceState) -> Result<(), String> {
    let start = Instant::now();
    loop {
        let state = service.query_status().map_err(explain)?.current_state;
        if state == wanted {
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(15) {
            return Err(format!("il servizio non risponde (stato {state:?})"));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn stop_service(service: &Service) -> Result<(), String> {
    match service.stop() {
        Ok(_) => {}
        Err(e) if has_code(&e, ERROR_SERVICE_NOT_ACTIVE) => return Ok(()),
        Err(e) => return Err(explain(e)),
    }
    wait_state(service, ServiceState::Stopped)
}

fn service_info(exe: &Path) -> ServiceInfo {
    ServiceInfo {
        name: NAME.into(),
        display_name: NAME.into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe.into(),
        launch_arguments: vec![SERVICE_ARG.into()],
        dependencies: vec![],
        account_name: None, // LocalSystem
        account_password: None,
    }
}

/// Registra il servizio (o aggiorna quello esistente) e lo avvia. Serve l'amministratore.
pub fn install() -> Result<(), String> {
    let info = service_info(&current_exe()?);
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .map_err(explain)?;
    let access = ServiceAccess::QUERY_STATUS
        | ServiceAccess::CHANGE_CONFIG
        | ServiceAccess::START
        | ServiceAccess::STOP;
    let service = match manager.create_service(&info, access) {
        Ok(s) => s,
        Err(e) if has_code(&e, ERROR_SERVICE_EXISTS) => {
            let s = manager.open_service(NAME, access).map_err(explain)?;
            stop_service(&s)?;
            s.change_config(&info).map_err(explain)?;
            s
        }
        Err(e) => return Err(explain(e)),
    };
    let _ = service.set_description("Accesso remoto anche con UAC, schermata di blocco e prima del login.");
    // Se il servizio cade, Windows lo riavvia
    let restart = ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(5) };
    let _ = service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(3600)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart; 3]),
    });
    allow_sas(HKEY_LOCAL_MACHINE, SAS_KEY, PARAMS_KEY).map_err(|e| format!("policy Ctrl+Alt+Canc: {e}"))?;
    service.start::<OsString>(&[]).map_err(explain)?;
    wait_state(&service, ServiceState::Running)
}

/// Ferma e rimuove il servizio; non è un errore se non c'è. Serve l'amministratore.
pub fn uninstall() -> Result<(), String> {
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE;
    let Some(service) = open_service(access)? else { return Ok(()) };
    stop_service(&service)?;
    let policy = restore_sas(HKEY_LOCAL_MACHINE, SAS_KEY, PARAMS_KEY);
    service.delete().map_err(explain)?;
    policy.map_err(|e| format!("servizio rimosso, ma non la policy Ctrl+Alt+Canc: {e}"))
}

/// Rilancia questo programma come amministratore e aspetta che finisca. Blocca il thread:
/// dall'interfaccia va chiamata in un thread a parte. Un'uscita diversa da 0 è un errore.
pub fn run_elevated(args: &[&str]) -> Result<(), String> {
    let (verb, file, params) = (wide("runas"), wide(current_exe()?), wide(arguments(args)));
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        // ShellExecuteW non restituisce il processo: per aspettarlo serve la versione Ex
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut info) == 0 {
            let e = io::Error::last_os_error();
            return Err(if e.raw_os_error() == Some(ERROR_CANCELLED as i32) {
                "autorizzazione negata".into()
            } else {
                e.to_string()
            });
        }
        let process = own(info.hProcess).map_err(|e| e.to_string())?;
        WaitForSingleObject(process.as_raw_handle(), INFINITE);
        let mut code = 1;
        check(GetExitCodeProcess(process.as_raw_handle(), &mut code)).map_err(|e| e.to_string())?;
        if code == 0 {
            Ok(())
        } else {
            Err(format!("operazione non riuscita (codice {code})"))
        }
    }
}

// ---- Policy di Ctrl+Alt+Canc ----

fn reg(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

fn reg_get(root: HKEY, key: &str, name: &str) -> io::Result<Option<u32>> {
    let (key, name, mut value, mut size) = (wide(key), wide(name), 0u32, 4u32);
    let out = &mut value as *mut u32;
    let flags = RRF_RT_REG_DWORD;
    match unsafe { RegGetValueW(root, key.as_ptr(), name.as_ptr(), flags, null_mut(), out.cast(), &mut size) }
    {
        ERROR_FILE_NOT_FOUND => Ok(None),
        code => reg(code).map(|_| Some(value)),
    }
}

fn reg_set(root: HKEY, key: &str, name: &str, value: u32) -> io::Result<()> {
    let (key, name) = (wide(key), wide(name));
    let data = &value as *const u32;
    reg(unsafe { RegSetKeyValueW(root, key.as_ptr(), name.as_ptr(), REG_DWORD, data.cast(), 4) })
}

fn reg_delete(root: HKEY, key: &str, name: &str) -> io::Result<()> {
    let (key, name) = (wide(key), wide(name));
    match unsafe { RegDeleteKeyValueW(root, key.as_ptr(), name.as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        code => reg(code),
    }
}

/// Permette SendSAS ai servizi (bit 1). Il valore di prima si ricorda: può averlo scelto
/// l'amministratore o un altro programma di controllo remoto.
fn allow_sas(root: HKEY, policy: &str, params: &str) -> io::Result<()> {
    let old = reg_get(root, policy, SAS_VALUE)?;
    if old.is_some_and(|v| v & 1 != 0) {
        return Ok(());
    }
    reg_set(root, params, OLD_SAS, old.unwrap_or(ABSENT))?;
    reg_set(root, policy, SAS_VALUE, old.unwrap_or(0) | 1)
}

/// Annulla `allow_sas`; non tocca una policy che c'era già.
fn restore_sas(root: HKEY, policy: &str, params: &str) -> io::Result<()> {
    match reg_get(root, params, OLD_SAS)? {
        None => return Ok(()),
        Some(ABSENT) => reg_delete(root, policy, SAS_VALUE)?,
        Some(old) => reg_set(root, policy, SAS_VALUE, old)?,
    }
    reg_delete(root, params, OLD_SAS)
}

/// Invia Ctrl+Alt+Canc. Dall'agent la richiesta passa al servizio, perché SendSAS è pensata
/// per chi gira nella sessione 0. True = richiesta inoltrata: Windows non dà conferma.
pub fn send_sas() -> bool {
    if !running_as_system() {
        return false;
    }
    let name = wide(SAS_EVENT);
    match unsafe { own(OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr())) } {
        Ok(event) => unsafe { SetEvent(event.as_raw_handle()) != 0 },
        Err(_) => sas_now(),
    }
}

fn sas_now() -> bool {
    unsafe {
        // solo da System32: mai una sas.dll messa accanto all'exe
        let dll = LoadLibraryExW(wide("sas.dll").as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if dll.is_null() {
            return false;
        }
        let Some(f) = GetProcAddress(dll, c"SendSAS".as_ptr().cast()) else { return false };
        let send: unsafe extern "system" fn(BOOL) = std::mem::transmute(f);
        send(0);
        true
    }
}

// ---- Servizio ----

windows_service::define_windows_service!(ffi_service_main, service_main);

/// Entry point di `--service`: ritorna quando il servizio si ferma.
pub fn run_service() -> Result<(), String> {
    windows_service::service_dispatcher::start(NAME, ffi_service_main).map_err(|e| {
        if has_code(&e, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT) {
            format!("{SERVICE_ARG} può essere usato solo dal gestore dei servizi di Windows")
        } else {
            explain(e)
        }
    })
}

/// Il servizio non ha finestre: gli errori finiscono in service.log nella cartella dati di
/// SYSTEM. Il file riparte da zero a ogni avvio e un messaggio ripetuto si scrive una volta.
#[derive(Default)]
struct Log {
    file: Option<std::fs::File>,
    last: String,
}

impl Log {
    fn new() -> Self {
        let dir = crate::config::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        Self { file: std::fs::File::create(dir.join("service.log")).ok(), last: String::new() }
    }

    fn write(&mut self, text: String) {
        if text != self.last {
            if let Some(f) = &mut self.file {
                let _ = io::Write::write_all(f, format!("{} {text}\r\n", crate::config::now()).as_bytes());
            }
            self.last = text;
        }
    }
}

fn service_main(_: Vec<OsString>) {
    let mut log = Log::new();
    if let Err(e) = supervise(&mut log) {
        log.write(format!("servizio terminato: {e}"));
    }
}

fn status(state: ServiceState, accept: ServiceControlAccept) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accept,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::ZERO,
        process_id: None,
    }
}

fn supervise(log: &mut Log) -> Result<(), String> {
    let wake = Arc::new(new_event(false).map_err(|e| e.to_string())?);
    let stop = Arc::new(AtomicBool::new(false));
    let handle = {
        let (wake, stop) = (wake.clone(), stop.clone());
        service_control_handler::register(NAME, move |control| {
            match control {
                ServiceControl::Stop | ServiceControl::Shutdown => stop.store(true, Ordering::SeqCst),
                ServiceControl::SessionChange(_) | ServiceControl::Interrogate => {}
                _ => return ServiceControlHandlerResult::NotImplemented,
            }
            signal(&wake);
            ServiceControlHandlerResult::NoError
        })
        .map_err(explain)?
    };
    let accept =
        ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN | ServiceControlAccept::SESSION_CHANGE;
    // L'evento esiste prima di dichiararsi attivi: solo SYSTEM lo può segnalare
    let sas = unsafe { own(CreateEventW(null(), 0, 0, wide(SAS_EVENT).as_ptr())) };
    handle.set_service_status(status(ServiceState::Running, accept)).map_err(explain)?;
    let result = match sas {
        Ok(sas) => {
            keep_agent(&wake, &sas, &stop, log, || unsafe { WTSGetActiveConsoleSessionId() }, spawn_agent);
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    };
    let mut end = status(ServiceState::Stopped, ServiceControlAccept::empty());
    if result.is_err() {
        end.exit_code = ServiceExitCode::ServiceSpecific(1);
    }
    let _ = handle.set_service_status(end);
    result
}

struct Agent {
    session: u32,
    process: OwnedHandle,
    started: Instant,
}

impl Agent {
    fn kill(self) {
        unsafe {
            TerminateProcess(self.process.as_raw_handle(), 0);
            // il prossimo agent deve trovare libere porta e pipe
            WaitForSingleObject(self.process.as_raw_handle(), 5000);
        }
    }
}

/// Attesa prima di rilanciare un agent che continua a cadere: 2, 4, 8… fino a 30 secondi.
fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs(30.min(2 << failures.min(4)))
}

/// La sessione su cui spostarsi; None = resta dov'è. Durante i cambi di utente Windows
/// risponde per un attimo 0xFFFFFFFF (nessuna console): non è un motivo per spostarsi.
fn move_to(current: Option<u32>, console: u32) -> Option<u32> {
    (console != u32::MAX && current != Some(console)).then_some(console)
}

/// Ciclo del servizio. `console` e `spawn` sono parametri per poterlo provare senza SYSTEM.
fn keep_agent(
    wake: &OwnedHandle,
    sas: &OwnedHandle,
    stop: &AtomicBool,
    log: &mut Log,
    console: impl Fn() -> u32,
    spawn: impl Fn(u32) -> Result<OwnedHandle, String>,
) {
    let mut agent: Option<Agent> = None;
    let mut failures = 0;
    let mut not_before = Instant::now();
    let mut last_session = None;
    while !stop.load(Ordering::SeqCst) {
        if let Some(dead) = agent.take_if(|a| signaled(&a.process)) {
            failures = if dead.started.elapsed() > Duration::from_secs(30) { 0 } else { failures + 1 };
            not_before = Instant::now() + retry_delay(failures);
            let mut code = 0;
            unsafe { GetExitCodeProcess(dead.process.as_raw_handle(), &mut code) };
            log.write(format!("agent terminato nella sessione {} (codice {code:#x})", dead.session));
        }
        if let Some(session) = move_to(agent.as_ref().map(|a| a.session), console()) {
            if let Some(old) = agent.take() {
                old.kill();
            }
            // una sessione nuova non sconta i fallimenti di quella vecchia
            if last_session.replace(session) != Some(session) {
                failures = 0;
                not_before = Instant::now();
            }
            if Instant::now() >= not_before {
                match spawn(session) {
                    Ok(process) => agent = Some(Agent { session, process, started: Instant::now() }),
                    Err(e) => {
                        failures += 1;
                        not_before = Instant::now() + retry_delay(failures);
                        log.write(format!("agent non avviato nella sessione {session}: {e}"));
                    }
                }
            }
        }
        let mut handles = vec![sas.as_raw_handle(), wake.as_raw_handle()];
        handles.extend(agent.as_ref().map(|a| a.process.as_raw_handle()));
        let ms = POLL.as_millis() as u32;
        let fired = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, ms) };
        if fired == WAIT_OBJECT_0 && !sas_now() {
            log.write("SendSAS non disponibile".into());
        } else if fired == WAIT_FAILED {
            thread::sleep(POLL);
        }
    }
    if let Some(a) = agent {
        a.kill();
    }
}

/// Avvia l'agent come SYSTEM sul desktop della sessione indicata.
fn spawn_agent(session: u32) -> Result<OwnedHandle, String> {
    let exe = current_exe()?;
    let step = |name: &'static str| move |e: io::Error| format!("{name}: {e}");
    unsafe {
        let mine = process_token(TOKEN_DUPLICATE | TOKEN_QUERY).map_err(step("OpenProcessToken"))?;
        let mut token = null_mut();
        let access = TOKEN_ALL_ACCESS;
        let kind = TokenPrimary;
        check(DuplicateTokenEx(
            mine.as_raw_handle(),
            access,
            null(),
            SecurityIdentification,
            kind,
            &mut token,
        ))
        .map_err(step("DuplicateTokenEx"))?;
        let token = own(token).map_err(step("DuplicateTokenEx"))?;
        let id = &session as *const u32;
        check(SetTokenInformation(token.as_raw_handle(), TokenSessionId, id.cast(), 4))
            .map_err(step("TokenSessionId"))?;

        let mut env = null_mut();
        check(CreateEnvironmentBlock(&mut env, token.as_raw_handle(), 0))
            .map_err(step("CreateEnvironmentBlock"))?;
        let mut desktop = wide(r"winsta0\default");
        let mut start: STARTUPINFOW = std::mem::zeroed();
        start.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        start.lpDesktop = desktop.as_mut_ptr();
        let mut info: PROCESS_INFORMATION = std::mem::zeroed();
        let mut command = wide(agent_command(&exe));
        let created = check(CreateProcessAsUserW(
            token.as_raw_handle(),
            wide(&exe).as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
            env,
            null(),
            &start,
            &mut info,
        ));
        DestroyEnvironmentBlock(env);
        created.map_err(step("CreateProcessAsUser"))?;
        drop(own(info.hThread));
        own(info.hProcess).map_err(step("CreateProcessAsUser"))
    }
}

// ---- Desktop di input ----

/// Desktop adottato da un thread: alla fine lo lascia e lo chiude, senza perdere handle.
struct Adopted {
    original: HDESK,
    current: HDESK,
}

impl Drop for Adopted {
    fn drop(&mut self) {
        unsafe {
            SetThreadDesktop(self.original);
            CloseDesktop(self.current);
        }
    }
}

thread_local!(static DESKTOP: RefCell<Option<Adopted>> = const { RefCell::new(None) });

fn desktop_name(desk: HDESK) -> Option<String> {
    let mut buf = [0u16; 256];
    let size = std::mem::size_of_val(&buf) as u32 - 2;
    let mut len = 0;
    unsafe {
        (GetUserObjectInformationW(desk, UOI_NAME, buf.as_mut_ptr().cast(), size, &mut len) != 0)
            .then(|| from_wide(buf.as_ptr()))
    }
}

/// Sposta il thread su `desk` (di cui prende possesso) se non è già lì.
fn adopt(desk: HDESK) -> bool {
    unsafe {
        let now = GetThreadDesktop(GetCurrentThreadId());
        let name = desktop_name(desk);
        // SetThreadDesktop fallisce se il thread ha finestre o hook
        if name.is_none() || name == desktop_name(now) || SetThreadDesktop(desk) == 0 {
            CloseDesktop(desk);
            return false;
        }
        DESKTOP.with_borrow_mut(|d| match d {
            Some(d) => {
                CloseDesktop(std::mem::replace(&mut d.current, desk));
            }
            None => *d = Some(Adopted { original: now, current: desk }),
        });
        true
    }
}

/// Aggancia il thread al desktop che riceve l'input (normale, UAC, blocco). True se è cambiato:
/// DC, bitmap e duplicazioni dello schermo creati prima vanno rifatti. Da chiamare a ogni ciclo
/// nei thread di cattura e di input, che non devono avere finestre né hook. Se il processo non
/// è SYSTEM non fa nulla.
pub fn follow_input_desktop() -> bool {
    if !running_as_system() {
        return false;
    }
    let access = DESKTOP_READOBJECTS
        | DESKTOP_CREATEWINDOW
        | DESKTOP_CREATEMENU
        | DESKTOP_HOOKCONTROL
        | DESKTOP_JOURNALRECORD
        | DESKTOP_JOURNALPLAYBACK
        | DESKTOP_ENUMERATE
        | DESKTOP_WRITEOBJECTS
        | DESKTOP_SWITCHDESKTOP;
    let desk = unsafe { OpenInputDesktop(0, 0, access) };
    !desk.is_null() && adopt(desk)
}

// ---- IPC tra agent e interfaccia ----

/// Dall'interfaccia all'agent.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcRequest {
    Status,
    NewPassword,
    Decide {
        allow: bool,
        id: u64,
    },
    /// impostazioni dell'utente da applicare all'host del servizio
    Settings(AgentSettings),
    Kick,
    Chat {
        text: String,
    },
    /// codice di risposta incollato nell'interfaccia
    InviteReply {
        code: String,
    },
    /// chiave di accesso sempre attivo da consegnare a chi controlla
    Trust {
        token: String,
    },
}

/// Le impostazioni dell'interfaccia che valgono anche per l'host del servizio.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct AgentSettings {
    pub relay: String,
    pub fixed_password: String,
    pub allow_input: bool,
    pub allow_clipboard: bool,
    pub allow_files: bool,
    pub ask_approval: bool,
    pub direct: bool,
    pub direct_port: u16,
    pub p2p: bool,
    /// dispositivi con accesso sempre attivo: identificativo, nome, chiave
    #[serde(default)]
    pub trusted: Vec<(String, String, String)>,
}

/// Dall'agent all'interfaccia.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcEvent {
    Status {
        id: String,
        password: String,
        relay: String,
        controlled_by: Option<String>,
        #[serde(default)]
        relay_ok: bool,
        /// richiesta di accesso aperta: numero e provenienza
        #[serde(default)]
        approval: Option<(u64, String)>,
        /// nome del PC che controlla
        #[serde(default)]
        remote_name: String,
        #[serde(default)]
        chat: Vec<(bool, String)>,
        /// stato della rete P2P e codice di invito
        #[serde(default)]
        wan: String,
        #[serde(default)]
        wan_ok: bool,
        #[serde(default)]
        invite: String,
    },
    AskApproval {
        id: u64,
        who: String,
    },
}

/// Una riga più lunga chiude la connessione: i messaggi veri sono di poche centinaia di byte.
const MAX_LINE: usize = 64 * 1024;
const WRITE_TIMEOUT: u32 = 2000;
/// Lettura e scrittura, senza FILE_CREATE_PIPE_INSTANCE: l'utente non può imitare il server.
const CLIENT_ACCESS: u32 = 0x0012_019B;

fn pipe_name(session: u32) -> String {
    format!(r"\\.\pipe\AstroDesk-{session}")
}

/// Accesso completo al proprietario, lettura e scrittura all'utente, nessun altro.
fn pipe_sddl(owner: &str, user: Option<&str>) -> String {
    let user = user.map(|u| format!("(A;;{CLIENT_ACCESS:#x};;;{u})")).unwrap_or_default();
    format!("O:{owner}D:P(A;;GA;;;{owner}){user}")
}

/// SID dell'utente collegato alla sessione; None prima del login. Funziona solo da SYSTEM.
fn session_user(session: u32) -> Option<String> {
    let mut token = null_mut();
    unsafe {
        check(WTSQueryUserToken(session, &mut token)).ok()?;
        token_user(&own(token).ok()?)
    }
}

struct Pipe {
    handle: OwnedHandle,
    /// segnalato per interrompere le attese
    stop: OwnedHandle,
    writing: Mutex<()>,
}

impl Pipe {
    fn new(handle: OwnedHandle) -> io::Result<Self> {
        Ok(Self { handle, stop: new_event(true)?, writing: Mutex::new(()) })
    }

    /// Crea la pipe, con un solo posto. Fallisce se il nome è già preso da qualcun altro.
    fn listen(name: &str, sddl: &str) -> io::Result<Self> {
        unsafe {
            let mut sd = null_mut();
            let text = wide(sddl);
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            ))?;
            let security = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let handle = own(CreateNamedPipeW(
                wide(name).as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                MAX_LINE as u32,
                MAX_LINE as u32,
                0,
                &security,
            ));
            LocalFree(sd);
            Self::new(handle?)
        }
    }

    /// Si collega solo se la pipe appartiene a `owner`: un altro programma potrebbe averne
    /// creata una con lo stesso nome per farsi dare la password.
    fn connect(name: &str, owner: &str) -> io::Result<Self> {
        unsafe {
            let handle = own(CreateFileW(
                wide(name).as_ptr(),
                CLIENT_ACCESS,
                0,
                null(),
                OPEN_EXISTING,
                // il server non può agire a nome dell'utente
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                null_mut(),
            ))?;
            if owner_sid(&handle).as_deref() != Some(owner) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Self::new(handle)
        }
    }

    /// Esegue un'operazione overlapped e ne aspetta la fine, il tempo massimo o `stop`.
    fn wait(&self, timeout: u32, start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> BOOL) -> io::Result<usize> {
        let done = new_event(true)?;
        let handle = self.handle.as_raw_handle();
        unsafe {
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.hEvent = done.as_raw_handle();
            let ov = &raw mut ov;
            if start(handle, ov) == 0 {
                match GetLastError() {
                    ERROR_IO_PENDING => {
                        let handles = [done.as_raw_handle(), self.stop.as_raw_handle()];
                        if WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout) != WAIT_OBJECT_0 {
                            CancelIoEx(handle, ov);
                        }
                    }
                    ERROR_PIPE_CONNECTED => return Ok(0),
                    code => return Err(io::Error::from_raw_os_error(code as i32)),
                }
            }
            // Aspetta davvero la fine (anche se annullata): il sistema usa ancora ov e il buffer
            let mut count = 0;
            check(GetOverlappedResult(handle, ov, &mut count, 1))?;
            Ok(count as usize)
        }
    }

    fn accept(&self, timeout: Duration) -> io::Result<()> {
        self.wait(timeout.as_millis() as u32, |h, ov| unsafe { ConnectNamedPipe(h, ov) }).map(|_| ())
    }

    /// Lato server: scollega il client; una lettura in corso finisce con un errore.
    fn disconnect(&self) {
        unsafe { DisconnectNamedPipe(self.handle.as_raw_handle()) };
    }

    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let (data, len) = (buf.as_mut_ptr(), buf.len() as u32);
        self.wait(INFINITE, |h, ov| unsafe { ReadFile(h, data, len, null_mut(), ov) })
    }

    fn send(&self, msg: &impl Serialize) -> io::Result<()> {
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        let _one = self.writing.lock().unwrap();
        let mut rest = &line[..];
        while !rest.is_empty() {
            let (data, len) = (rest.as_ptr(), rest.len() as u32);
            match self.wait(WRITE_TIMEOUT, |h, ov| unsafe { WriteFile(h, data, len, null_mut(), ov) })? {
                0 => return Err(io::ErrorKind::WriteZero.into()),
                n => rest = &rest[n..],
            }
        }
        Ok(())
    }

    /// Passa a `each` ogni messaggio finché la connessione regge e `each` risponde true.
    /// Le righe non valide si saltano: potrebbero venire da una versione diversa.
    fn receive<T: DeserializeOwned>(&self, mut each: impl FnMut(T) -> bool) {
        let mut line = Vec::new();
        let mut buf = [0; 4096];
        while let Ok(n @ 1..) = self.read(&mut buf) {
            for &b in &buf[..n] {
                if b != b'\n' {
                    line.push(b);
                    if line.len() > MAX_LINE {
                        return;
                    }
                    continue;
                }
                if serde_json::from_slice(&line).is_ok_and(|msg| !each(msg)) {
                    return;
                }
                line.clear();
            }
        }
    }
}

fn owner_sid(handle: &OwnedHandle) -> Option<String> {
    unsafe {
        let (mut owner, mut sd) = (null_mut(), null_mut());
        let code = GetSecurityInfo(
            handle.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        );
        if code != ERROR_SUCCESS {
            return None;
        }
        let text = sid_text(owner);
        LocalFree(sd);
        text
    }
}

/// Lato agent: apre la pipe della sessione e ritorna subito (lavora in due thread).
/// `handler` risponde alle richieste; `events` porta i messaggi spontanei. Si serve
/// un'interfaccia alla volta. Un evento inviato mentre non è collegata si perde: per
/// AskApproval deve decidere un tempo massimo dell'agent.
pub fn ipc_server(
    handler: impl Fn(IpcRequest) -> Option<IpcEvent> + Send + Sync + 'static,
    events: Receiver<IpcEvent>,
) {
    let Some(session) = own_session() else { return };
    serve(pipe_name(session), SYSTEM_SID.into(), move || session_user(session), handler, events);
}

fn serve(
    name: String,
    owner: String,
    user: impl Fn() -> Option<String> + Send + 'static,
    handler: impl Fn(IpcRequest) -> Option<IpcEvent> + Send + 'static,
    events: Receiver<IpcEvent>,
) {
    let connected: Arc<Mutex<Option<Arc<Pipe>>>> = Arc::default();
    let target = connected.clone();
    thread::spawn(move || {
        for event in events {
            let pipe = target.lock().unwrap().clone();
            if let Some(pipe) = pipe {
                if pipe.send(&event).is_err() {
                    // interfaccia bloccata: meglio che si ricolleghi
                    pipe.disconnect();
                }
            }
        }
    });
    thread::spawn(move || loop {
        // I permessi valgono per l'utente di adesso: al login la pipe si rifà
        let sid = user();
        let Ok(pipe) = Pipe::listen(&name, &pipe_sddl(&owner, sid.as_deref())).map(Arc::new) else {
            thread::sleep(Duration::from_millis(500));
            continue;
        };
        while user() == sid {
            match pipe.accept(POLL) {
                Ok(()) => {
                    *connected.lock().unwrap() = Some(pipe.clone());
                    pipe.receive(|request| handler(request).is_none_or(|answer| pipe.send(&answer).is_ok()));
                    *connected.lock().unwrap() = None;
                    pipe.disconnect();
                }
                Err(e) if e.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) => {}
                Err(_) => {
                    // client già andato via prima di essere accettato
                    pipe.disconnect();
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    });
}

/// Lato interfaccia: collegamento all'agent della propria sessione.
pub struct IpcClient {
    pipe: Arc<Pipe>,
    events: Receiver<IpcEvent>,
    alive: Arc<AtomicBool>,
}

impl IpcClient {
    /// None se il servizio non è attivo o l'agent non è ancora pronto: si riprova più tardi.
    pub fn connect() -> Option<Self> {
        Self::open(&pipe_name(own_session()?), SYSTEM_SID)
    }

    fn open(name: &str, owner: &str) -> Option<Self> {
        let pipe = Arc::new(Pipe::connect(name, owner).ok()?);
        let alive = Arc::new(AtomicBool::new(true));
        let (tx, events) = mpsc::channel();
        let (reader, flag) = (pipe.clone(), alive.clone());
        thread::spawn(move || {
            reader.receive(|event| tx.send(event).is_ok());
            flag.store(false, Ordering::SeqCst);
        });
        Some(Self { pipe, events, alive })
    }

    /// False se il collegamento è caduto: va rifatto con `connect`.
    pub fn send(&self, request: IpcRequest) -> bool {
        self.connected() && self.pipe.send(&request).is_ok()
    }

    pub fn try_recv(&self) -> Option<IpcEvent> {
        self.events.try_recv().ok()
    }

    pub fn connected(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

impl Drop for IpcClient {
    fn drop(&mut self) {
        // ferma il thread di lettura, che chiude la pipe
        signal(&self.pipe.stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    fn my_sid() -> String {
        token_user(&process_token(TOKEN_QUERY).unwrap()).unwrap()
    }

    fn test_pipe() -> String {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        format!(r"\\.\pipe\AstroDesk-test-{}-{n}", std::process::id())
    }

    fn wait_for<T>(mut f: impl FnMut() -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "tempo scaduto");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn state(password: &str) -> IpcEvent {
        IpcEvent::Status {
            id: "123456789".into(),
            password: password.into(),
            relay: "Online\n\"relay\" è".into(),
            controlled_by: None,
            relay_ok: true,
            approval: None,
            remote_name: String::new(),
            chat: Vec::new(),
            wan: "Online con l'ID (rete P2P)".into(),
            wan_ok: true,
            invite: "AD1-ABCDE".into(),
        }
    }

    /// Server di prova; `Decide` torna indietro come AskApproval con lo stesso id.
    fn start_server(name: &str) -> mpsc::Sender<IpcEvent> {
        let (tx, rx) = mpsc::channel();
        let me = my_sid();
        let user = me.clone();
        serve(
            name.into(),
            me,
            move || Some(user.clone()),
            |r| match r {
                IpcRequest::Status => Some(state("vecchia")),
                IpcRequest::NewPassword => None,
                IpcRequest::Decide { allow, id } => {
                    Some(IpcEvent::AskApproval { id, who: allow.to_string() })
                }
                _ => None,
            },
            rx,
        );
        tx
    }

    fn client(name: &str) -> IpcClient {
        wait_for(|| IpcClient::open(name, &my_sid()))
    }

    #[test]
    fn messaggi_ipc_in_json() {
        let json = |v: &IpcRequest| serde_json::to_string(v).unwrap();
        assert_eq!(json(&IpcRequest::Status), r#"{"type":"status"}"#);
        assert_eq!(json(&IpcRequest::NewPassword), r#"{"type":"new_password"}"#);
        let decide = IpcRequest::Decide { allow: true, id: u64::MAX };
        assert_eq!(json(&decide), r#"{"type":"decide","allow":true,"id":18446744073709551615}"#);
        assert_eq!(serde_json::from_str::<IpcRequest>(&json(&decide)).unwrap(), decide);
        for event in [state("pw"), IpcEvent::AskApproval { id: 0, who: String::new() }] {
            let text = serde_json::to_string(&event).unwrap();
            assert!(!text.contains('\n'), "un messaggio deve stare su una riga");
            assert_eq!(serde_json::from_str::<IpcEvent>(&text).unwrap(), event);
        }
        assert!(serde_json::from_str::<IpcRequest>(r#"{"type":"altro"}"#).is_err());
    }

    /// Rilegge la riga con la funzione di Windows usata dai programmi.
    fn split(command: &str) -> Vec<String> {
        unsafe {
            let mut n = 0;
            let list = CommandLineToArgvW(wide(command).as_ptr(), &mut n);
            let args = (0..n as usize).map(|i| from_wide(*list.add(i))).collect();
            LocalFree(list.cast());
            args
        }
    }

    #[test]
    fn argomenti_e_percorsi() {
        let args =
            ["--install-service", "", "con spazi", r"C:\fine\", r"C:\con spazi\", r#"a\"b"#, r#"\\"#, "è\t"];
        assert_eq!(split(&format!("x {}", arguments(&args)))[1..], args);
        assert_eq!(arguments(&[]), "");
        let exe = Path::new(r"C:\Program Files\AstroDesk\astrodesk.exe");
        assert_eq!(agent_command(exe), r#""C:\Program Files\AstroDesk\astrodesk.exe" --agent"#);
        assert_eq!(split(&agent_command(exe)), [exe.to_str().unwrap(), "--agent"]);
        let info = service_info(exe);
        assert_eq!(
            (info.executable_path.as_path(), &info.launch_arguments[..]),
            (exe, &["--service".into()][..])
        );
        assert!(info.account_name.is_none() && info.start_type == ServiceStartType::AutoStart);
        assert_eq!(pipe_name(3), r"\\.\pipe\AstroDesk-3");
        assert_eq!(pipe_sddl("S-1-5-18", None), "O:S-1-5-18D:P(A;;GA;;;S-1-5-18)");
        assert_eq!(pipe_sddl("A", Some("B")), "O:AD:P(A;;GA;;;A)(A;;0x12019b;;;B)");
    }

    #[test]
    fn rilancio_e_cambio_sessione() {
        let secs: Vec<u64> = [0, 1, 2, 3, 4, 99].map(|n| retry_delay(n).as_secs()).into();
        assert_eq!(secs, [2, 4, 8, 16, 30, 30]);
        assert_eq!(move_to(None, 1), Some(1));
        assert_eq!(move_to(Some(1), 1), None);
        assert_eq!(move_to(Some(1), 2), Some(2));
        assert_eq!(move_to(Some(1), u32::MAX), None);
        assert_eq!(move_to(None, u32::MAX), None);
    }

    #[test]
    fn agent_tenuto_vivo() {
        // processi veri al posto dell'agent: (sessione, pid)
        let started: Arc<Mutex<Vec<(u32, u32)>>> = Arc::default();
        let console = Arc::new(AtomicU32::new(u32::MAX));
        let (wake, stop) = (Arc::new(new_event(false).unwrap()), Arc::new(AtomicBool::new(false)));
        let service = {
            let (list, console, wake, stop) = (started.clone(), console.clone(), wake.clone(), stop.clone());
            thread::spawn(move || {
                let spawn = |session| {
                    if session == 9 {
                        return Err("sessione non pronta".into());
                    }
                    let child = std::process::Command::new("ping")
                        .args(["-n", "60", "127.0.0.1"])
                        .stdout(std::process::Stdio::null())
                        .spawn()
                        .unwrap();
                    list.lock().unwrap().push((session, child.id()));
                    Ok(OwnedHandle::from(child))
                };
                let sas = new_event(false).unwrap();
                keep_agent(&wake, &sas, &stop, &mut Log::default(), || console.load(Ordering::SeqCst), spawn);
            })
        };
        let open = |pid| unsafe { own(OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid)) };
        let nth = |n: usize| wait_for(|| started.lock().unwrap().get(n).copied());
        let switch = |session| {
            console.store(session, Ordering::SeqCst);
            signal(&wake);
        };
        thread::sleep(Duration::from_millis(100));
        assert!(started.lock().unwrap().is_empty(), "nessuna console, nessun agent");
        switch(1);
        let (session, pid) = nth(0);
        let first = open(pid).unwrap();
        assert_eq!(session, 1);
        // console assente per un attimo e risvegli ripetuti: l'agent resta quello
        switch(u32::MAX);
        for _ in 0..50 {
            signal(&wake);
            thread::sleep(Duration::from_millis(2));
        }
        assert!(!signaled(&first) && started.lock().unwrap().len() == 1);
        // cambio di utente: il vecchio muore, il nuovo parte subito
        let begin = Instant::now();
        switch(2);
        let (session, pid) = nth(1);
        assert!(session == 2 && signaled(&first) && begin.elapsed() < Duration::from_secs(1));
        // agent caduto: si rilancia, ma non a raffica
        let second = open(pid).unwrap();
        let begin = Instant::now();
        unsafe { TerminateProcess(second.as_raw_handle(), 1) };
        let (session, pid) = nth(2);
        assert!(session == 2 && begin.elapsed() >= Duration::from_secs(2));
        // avvio fallito in una sessione: quella dopo non ne paga l'attesa
        let third = open(pid).unwrap();
        switch(9);
        wait_for(|| signaled(&third).then_some(()));
        let begin = Instant::now();
        switch(3);
        let (session, pid) = nth(3);
        assert!(session == 3 && begin.elapsed() < Duration::from_secs(1));
        // allo stop del servizio non resta nulla
        let last = open(pid).unwrap();
        stop.store(true, Ordering::SeqCst);
        signal(&wake);
        service.join().unwrap();
        assert!(signaled(&last));
        assert_eq!(started.lock().unwrap().len(), 4);
    }

    #[test]
    fn ipc_richieste_ed_eventi() {
        let name = test_pipe();
        let events = start_server(&name);
        let c = client(&name);
        assert!(c.send(IpcRequest::Status));
        assert_eq!(wait_for(|| c.try_recv()), state("vecchia"));
        // NewPassword non ha risposta diretta: arriva un evento spontaneo
        assert!(c.send(IpcRequest::NewPassword));
        events.send(state("nuova")).unwrap();
        assert_eq!(wait_for(|| c.try_recv()), state("nuova"));
        assert!(c.try_recv().is_none());
    }

    #[test]
    fn ipc_traffico_nei_due_sensi() {
        const N: u64 = 2000;
        let name = test_pipe();
        let events = start_server(&name);
        let c = client(&name);
        assert!(c.send(IpcRequest::Status));
        wait_for(|| c.try_recv());
        let push = thread::spawn(move || {
            for id in 0..N {
                events.send(IpcEvent::AskApproval { id, who: "evento".into() }).unwrap();
            }
            events
        });
        for id in 0..N {
            assert!(c.send(IpcRequest::Decide { allow: true, id }));
        }
        // nessun messaggio perso, spezzato o fuori ordine
        let (mut pushed, mut answered) = (0, 0);
        while pushed < N || answered < N {
            match wait_for(|| c.try_recv()) {
                IpcEvent::AskApproval { id, who } if who == "evento" => {
                    assert_eq!(id, pushed);
                    pushed += 1;
                }
                IpcEvent::AskApproval { id, .. } => {
                    assert_eq!(id, answered);
                    answered += 1;
                }
                other => panic!("inatteso: {other:?}"),
            }
        }
        drop(push.join().unwrap());
    }

    #[test]
    fn ipc_ricollegamento_e_righe_non_valide() {
        let name = test_pipe();
        let events = start_server(&name);
        for _ in 0..30 {
            let c = client(&name);
            // un solo posto: il secondo client aspetta
            assert!(IpcClient::open(&name, &my_sid()).is_none());
            assert!(c.send(IpcRequest::Status));
            wait_for(|| c.try_recv());
        }
        // evento a cavallo di due collegamenti: può perdersi o arrivare dopo, il server resta in piedi
        events.send(state("persa")).unwrap();
        let c = client(&name);
        c.pipe.send(&"riga che non è una richiesta").unwrap();
        assert!(c.send(IpcRequest::Status));
        wait_for(|| c.try_recv().filter(|e| *e == state("vecchia")));
        // riga enorme: il server chiude e accetta il prossimo
        let _ = c.pipe.send(&"x".repeat(MAX_LINE * 2));
        wait_for(|| (!c.connected()).then_some(()));
        assert!(!c.send(IpcRequest::Status));
        drop(c);
        let c = client(&name);
        assert!(c.send(IpcRequest::Status));
        wait_for(|| c.try_recv());
    }

    #[test]
    fn ipc_client_bloccato_non_ferma_il_server() {
        let name = test_pipe();
        let events = start_server(&name);
        // collegato ma non legge mai
        let stuck = wait_for(|| Pipe::connect(&name, &my_sid()).ok());
        stuck.send(&IpcRequest::Status).unwrap();
        let mut buf = [0; 1024];
        assert!(stuck.read(&mut buf).unwrap() > 0);
        for id in 0..4 {
            events.send(IpcEvent::AskApproval { id, who: "x".repeat(60_000) }).unwrap();
        }
        let c = client(&name); // il posto si libera dopo WRITE_TIMEOUT
        assert!(c.send(IpcRequest::Decide { allow: false, id: 77 }));
        wait_for(|| c.try_recv().filter(|e| matches!(e, IpcEvent::AskApproval { id: 77, .. })));
    }

    #[test]
    fn ipc_solo_con_i_permessi_giusti() {
        let (name, me) = (test_pipe(), my_sid());
        let pipe = Pipe::listen(&name, &pipe_sddl(&me, None)).unwrap();
        assert_eq!(owner_sid(&pipe.handle), Some(me.clone()));
        // il nome è preso: nessuno può mettersi in mezzo
        assert!(Pipe::listen(&name, &pipe_sddl(&me, None)).is_err());
        // una pipe che non è di SYSTEM viene rifiutata dall'interfaccia vera
        if me != SYSTEM_SID {
            let e = Pipe::connect(&name, SYSTEM_SID).err().unwrap();
            assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
            assert!(e.raw_os_error().is_none(), "rifiutata per il proprietario, non da Windows");
        }
        // utente non in elenco: accesso negato da Windows
        if me != SYSTEM_SID {
            let name = test_pipe();
            let _pipe = Pipe::listen(&name, &format!("O:{me}D:P(A;;GA;;;SY)")).unwrap();
            let e = Pipe::connect(&name, &me).err().unwrap();
            assert_eq!(e.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32));
        }
        // i permessi dati all'utente bastano per collegarsi
        let name = test_pipe();
        let _pipe = Pipe::listen(&name, &format!("O:{me}D:P(A;;{CLIENT_ACCESS:#x};;;{me})")).unwrap();
        Pipe::connect(&name, &me).unwrap();
    }

    #[test]
    fn ipc_pipe_rifatta_al_login() {
        let (name, me) = (test_pipe(), my_sid());
        let logged = Arc::new(AtomicBool::new(false));
        let (flag, user) = (logged.clone(), me.clone());
        let (_tx, rx) = mpsc::channel();
        serve(
            name.clone(),
            me.clone(),
            move || flag.load(Ordering::SeqCst).then(|| user.clone()),
            |_| Some(state("x")),
            rx,
        );
        let aces = || {
            let pipe = Pipe::connect(&name, &me).ok()?;
            unsafe {
                let (mut dacl, mut sd) = (null_mut(), null_mut());
                GetSecurityInfo(
                    pipe.handle.as_raw_handle(),
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    &mut dacl,
                    null_mut(),
                    &mut sd,
                );
                let n = (*dacl).AceCount;
                LocalFree(sd);
                Some(n)
            }
        };
        assert_eq!(wait_for(aces), 1);
        logged.store(true, Ordering::SeqCst);
        wait_for(|| aces().filter(|&n| n == 2));
    }

    #[test]
    fn policy_sas_ripristinata() {
        // stessa logica di HKLM, provata in una chiave temporanea dell'utente
        let base = format!(r"Software\AstroDesk-test-{}", std::process::id());
        let (policy, params) = (format!(r"{base}\Policy"), format!(r"{base}\Params"));
        let root = HKEY_CURRENT_USER;
        let get = || reg_get(root, &policy, SAS_VALUE).unwrap();
        for (old, during) in [(None, 1), (Some(0), 1), (Some(2), 3), (Some(1), 1), (Some(3), 3)] {
            match old {
                Some(v) => reg_set(root, &policy, SAS_VALUE, v).unwrap(),
                None => reg_delete(root, &policy, SAS_VALUE).unwrap(),
            }
            allow_sas(root, &policy, &params).unwrap();
            allow_sas(root, &policy, &params).unwrap(); // installato due volte
            assert_eq!(get(), Some(during));
            restore_sas(root, &policy, &params).unwrap();
            restore_sas(root, &policy, &params).unwrap();
            assert_eq!(get(), old);
        }
        unsafe { RegDeleteTreeW(root, wide(&base).as_ptr()) };
    }

    /// Un desktop di prova, invisibile: lo schermo dell'utente non cambia.
    fn test_desktop(name: &str) -> HDESK {
        let all = 0x1FF;
        let desk = unsafe { CreateDesktopW(wide(name).as_ptr(), null(), null(), 0, all, null()) };
        assert!(!desk.is_null());
        desk
    }

    #[test]
    fn cambio_di_desktop() {
        let here = || desktop_name(unsafe { GetThreadDesktop(GetCurrentThreadId()) }).unwrap();
        let name = format!("AstroDeskTest{}", std::process::id());
        for _ in 0..20 {
            let name = name.clone();
            thread::spawn(move || {
                let start = here();
                assert!(adopt(test_desktop(&name)));
                assert_eq!(here(), name);
                // già lì: nessun cambio
                assert!(!adopt(test_desktop(&name)));
                let back = unsafe { OpenDesktopW(wide(&start).as_ptr(), 0, 0, 0x1FF) };
                assert!(adopt(back));
                assert_eq!(here(), start);
                assert!(adopt(test_desktop(&name)));
            })
            .join()
            .unwrap();
        }
        // finiti i thread nessuno tiene più aperto il desktop
        let desk = unsafe { OpenDesktopW(wide(&name).as_ptr(), 0, 0, 0x1FF) };
        assert!(desk.is_null(), "handle del desktop non chiuso");
    }

    #[test]
    fn senza_system_non_fa_nulla() {
        assert!(!is_agent());
        if !running_as_system() {
            assert!(!follow_input_desktop());
            assert!(!send_sas());
            assert!(agent_init().is_err());
        }
        assert!(parent_pid().is_some_and(|p| p != 0));
        assert!(own_session().is_some());
        // fuori dal gestore dei servizi deve tornare subito con un errore chiaro
        assert!(run_service().unwrap_err().contains(SERVICE_ARG));
    }
}
