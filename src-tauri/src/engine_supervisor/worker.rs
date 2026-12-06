//! Le processus worker : le seul endroit où tourne le code natif de transcribe.cpp.
//! Il possède le modèle, la session et le flux, et sert les [`Request`] jusqu'à ce
//! que le parent ferme son stdin.
//!
//! Un thread dédié lit stdin pour que les écritures du parent ne bloquent jamais,
//! et le worker se termine dès que le parent disparaît, même s'il est bloqué.

use super::protocol::{
    read_message, write_message, DeviceInfo, DeviceSelector, LoadedInfo, Request, Response,
};
use super::{CPU_ONLY_FLAG, LOG_LEVEL_ENV};
use log::{debug, error, warn, LevelFilter, Log, Metadata, Record};
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use transcribe_cpp::{
    Backend, BackendMask, DeviceType, ErrorKind, Feature, Model, ModelOptions, Session, Stream,
};

/// Préfixe des lignes de log du worker, pour que le parent les distingue de la
/// sortie native brute (ex. un message `GGML_ASSERT` juste avant un abandon).
pub(super) const LOG_LINE_PREFIX: &str = "\u{1}";

/// Une requête telle que le lecteur de stdin la passe à la boucle principale.
struct Incoming {
    request: Request,
    pcm: Vec<f32>,
}

pub fn run() -> i32 {
    // Prend le vrai stdout pour le protocole avant que le moindre code natif tourne,
    // et redirige le fd 1 vers stderr : ggml écrit par endroits sur stdout, et le
    // moindre octet égaré y corromprait le flux du protocole.
    let protocol_out = match take_stdout_for_protocol() {
        Ok(file) => file,
        Err(e) => {
            eprintln!("transcribe worker: failed to claim stdout: {e}");
            return 2;
        }
    };
    init_logger();

    let (requests_tx, requests) = mpsc::channel();
    if let Err(e) = thread::Builder::new()
        .name("transcribe-worker-in".into())
        .spawn(move || read_requests(requests_tx))
    {
        error!("Failed to start the request reader: {}", e);
        return 2;
    }

    transcribe_cpp::init_logging();
    // Enregistrer un backend GPU exécute le code de son pilote : c'est donc ici qu'un
    // pilote défaillant plante ou se bloque, avant la réponse au hello.
    let cpu_only = std::env::args_os().any(|arg| arg == CPU_ONLY_FLAG);
    inject_fault("init", !cpu_only);
    let init = if cpu_only {
        transcribe_cpp::init_backends_with(None::<&Path>, BackendMask::CPU)
    } else {
        transcribe_cpp::init_backends_default()
    };
    // L'init n'échoue que si aucun périphérique de calcul n'a été enregistré, ce
    // qu'aucun autre worker ne pourrait corriger non plus : le hello le signale.
    let init_error = init
        .err()
        .map(|e| format!("Failed to initialize transcribe.cpp backends: {e}"));
    debug!(
        "transcribe.cpp allowed backends: {:#x}",
        transcribe_cpp::allowed_backends().bits()
    );

    let mut output = protocol_out;
    let mut session: Option<(Session, LoadedInfo)> = None;

    while let Ok(Incoming { request, pcm }) = requests.recv() {
        let finished_run = matches!(request, Request::Run { .. });
        let response = match request {
            Request::Hello { list_devices } => match &init_error {
                Some(message) => Response::Error(message.clone()),
                None => Response::Hello {
                    devices: list_devices.then(|| {
                        inject_fault("list", !cpu_only);
                        transcribe_cpp::devices()
                            .iter()
                            .map(DeviceInfo::from_device)
                            .collect()
                    }),
                },
            },
            Request::Load {
                path,
                backend,
                device,
            } => {
                // Libère d'abord l'éventuel modèle précédent pour ne pas en détenir deux à la fois.
                session = None;
                match load(&path, backend, device) {
                    Ok(loaded) => {
                        let info = loaded.1.clone();
                        session = Some(loaded);
                        Response::Loaded(info)
                    }
                    Err(e) => Response::Error(e),
                }
            }
            Request::Run { options } => match session.as_mut() {
                Some((session, info)) => {
                    if inject_fault("run", info.on_gpu) {
                        injected_backend_error()
                    } else {
                        match session.run(&pcm, &options) {
                            Ok(transcript) => Response::Transcript(transcript),
                            Err(e) => run_error(e),
                        }
                    }
                }
                None => not_loaded(),
            },
            Request::StreamBegin { run, stream } => match session.as_mut() {
                Some((session, info)) => match session.stream(&run, &stream) {
                    Ok(stream) => {
                        if write_message(&mut output, &Response::Ok, None).is_err() {
                            return 1;
                        }
                        let on_gpu = info.on_gpu;
                        if let Err(e) = serve_stream(stream, &requests, &mut output, on_gpu) {
                            error!("Protocol write failed during stream: {}", e);
                            return 1;
                        }
                        continue;
                    }
                    Err(e) => run_error(e),
                },
                None => not_loaded(),
            },
            Request::Feed | Request::Finalize { .. } | Request::StreamReset => {
                Response::Error("no active stream".to_string())
            }
        };
        if let Err(e) = write_message(&mut output, &response, None) {
            error!("Protocol write failed: {}", e);
            return 1;
        }
        // Après la réponse, pour ne jamais retarder la transcription.
        if finished_run {
            drop(pcm);
        }
    }
    // Inatteignable en pratique : le lecteur termine le processus sur EOF.
    0
}

/// Le lecteur de stdin. Transmet les requêtes à la boucle principale et termine
/// le processus quand le parent ferme stdin (déchargement, sortie, ou mort du parent).
/// Les annulations n'atteignent jamais le worker : le parent le tue à la place.
/// `_exit` saute les destructeurs statiques C++ : un modèle encore vivant à ce
/// moment ne peut pas déclencher les asserts de fermeture de ggml-metal, et l'OS
/// récupère sa mémoire CPU et GPU.
fn read_requests(requests: mpsc::Sender<Incoming>) -> ! {
    let mut input = BufReader::new(io::stdin().lock());
    loop {
        match read_message::<Request>(&mut input) {
            Ok(Some((request, pcm))) => {
                if requests.send(Incoming { request, pcm }).is_err() {
                    exit_now(1);
                }
            }
            Ok(None) => exit_now(0),
            Err(e) => {
                error!("Protocol read failed: {}", e);
                exit_now(1);
            }
        }
    }
}

fn exit_now(code: i32) -> ! {
    let _ = io::stderr().flush();
    // SAFETY: `_exit` ne fait que terminer le processus ; rien ne s'exécute ensuite.
    unsafe { libc::_exit(code) }
}

/// Sert les requêtes sur un flux actif jusqu'à ce qu'il soit finalisé ou réinitialisé.
fn serve_stream(
    mut stream: Stream<'_>,
    requests: &mpsc::Receiver<Incoming>,
    output: &mut impl Write,
    on_gpu: bool,
) -> io::Result<()> {
    while let Ok(Incoming { request, pcm }) = requests.recv() {
        let (response, done) = match request {
            Request::Feed => {
                if inject_fault("feed", on_gpu) {
                    write_message(output, &injected_backend_error(), None)?;
                    continue;
                }
                match stream.feed(&pcm) {
                    Ok(update) => {
                        let text = (update.committed_changed || update.tentative_changed)
                            .then(|| stream.text());
                        (Response::Fed { update, text }, false)
                    }
                    Err(e) => (run_error(e), false),
                }
            }
            Request::Finalize { want_language } => {
                if inject_fault("finalize", on_gpu) {
                    write_message(output, &injected_backend_error(), None)?;
                    break;
                }
                match stream.finalize() {
                    Ok(update) => {
                        let language = if want_language {
                            stream.snapshot().language
                        } else {
                            None
                        };
                        let text = stream.text();
                        (
                            Response::Finalized {
                                update,
                                text,
                                language,
                            },
                            true,
                        )
                    }
                    // Finalize termine le flux même en cas d'échec.
                    Err(e) => (run_error(e), true),
                }
            }
            Request::StreamReset => {
                stream.reset();
                (Response::Ok, true)
            }
            _ => (
                Response::Error("a stream is active; finalize or reset it first".to_string()),
                false,
            ),
        };
        write_message(output, &response, None)?;
        if done {
            break;
        }
    }
    Ok(())
}

fn not_loaded() -> Response {
    Response::Error("no model loaded".to_string())
}

/// Un run, un feed ou un finalize en échec. Une erreur de backend (un périphérique
/// GPU perdu, un calcul de graphe raté) peut rendre le backend de ce processus
/// inutilisable pour tous les runs suivants : elle a donc sa propre réponse et le
/// parent remplace le worker.
fn run_error(e: transcribe_cpp::Error) -> Response {
    if e.kind() == ErrorKind::Backend {
        Response::BackendError(e.to_string())
    } else {
        Response::Error(e.to_string())
    }
}

fn injected_backend_error() -> Response {
    Response::BackendError("injected backend error".to_string())
}

fn load(
    path: &Path,
    backend: Backend,
    selector: DeviceSelector,
) -> Result<(Session, LoadedInfo), String> {
    let device = match selector {
        DeviceSelector::Auto => None,
        DeviceSelector::Key(key) => {
            let found = transcribe_cpp::devices().into_iter().find(|d| {
                let info = DeviceInfo::from_device(d);
                info.is_gpu() && info.key == key
            });
            if found.is_none() {
                warn!(
                    "Stored transcribe GPU device '{}' is no longer available; using automatic device selection",
                    key
                );
            }
            found
        }
        DeviceSelector::Index(index) => {
            let device = transcribe_cpp::devices()
                .into_iter()
                .find(|d| d.index == Some(index))
                .ok_or_else(|| {
                    format!("No compute device with index {index} (see --list-devices)")
                })?;
            if matches!(device.device_type, DeviceType::Accel | DeviceType::Unknown) {
                return Err(format!(
                    "Device index {index} ({}) cannot host a model",
                    device.kind
                ));
            }
            Some(device)
        }
    };

    inject_fault("load", backend != Backend::Cpu);
    let model = Model::load_with(
        path,
        &ModelOptions {
            backend,
            device,
            ..Default::default()
        },
    )
    .map_err(|e| format!("Failed to load model: {e}"))?;
    let session = model
        .session()
        .map_err(|e| format!("Failed to create session: {e}"))?;
    let bound = model.device().ok().map(|d| DeviceInfo::from_device(&d));
    let backend_name = model.backend();
    let info = LoadedInfo {
        arch: model.arch(),
        variant: model.variant(),
        on_gpu: match &bound {
            Some(device) => device.is_gpu(),
            None => !backend_name.is_empty() && !backend_name.eq_ignore_ascii_case("cpu"),
        },
        backend: backend_name,
        device: bound
            .as_ref()
            .map(|d| d.label().to_string())
            .unwrap_or_else(|| "unknown".to_string()),
        capabilities: model
            .capabilities()
            .map_err(|e| format!("Failed to read model capabilities: {e}"))?,
        supports_initial_prompt: model.supports(Feature::InitialPrompt),
        supports_long_form: model.supports(Feature::LongForm),
        supports_vocabulary: model.supports(Feature::Vocabulary),
    };
    Ok((session, info))
}

/// Injection de fautes en build de debug pour exercer la reprise après plantage ou blocage :
/// `VOICE_WORKER_FAULT=<abort|segv|hang|backend>@<init|list|load|run|feed|finalize>`
/// (`abort` est la fin d'un `GGML_ASSERT`, `segv` une vraie écriture mémoire invalide,
/// `backend` une erreur de backend comme un périphérique perdu, qui renvoie true pour que
/// l'appelant réponde avec ; seulement à `run`, `feed` et `finalize`)
/// (`init` est l'enregistrement des backends, avant le hello). Avec `VOICE_WORKER_FAULT_ONCE=<marker
/// path>`, elle ne se déclenche que dans le premier worker qui atteint cette étape (le
/// fichier marqueur note qu'elle s'est déclenchée). Avec `VOICE_WORKER_FAULT_GPU_ONLY=1`, elle
/// ne se déclenche que sur un GPU (l'init des backends et la liste des périphériques comptent
/// comme travail GPU sauf si le worker est CPU seul), pour que la reprise sur CPU puisse réussir.
#[cfg(debug_assertions)]
fn inject_fault(stage: &str, on_gpu: bool) -> bool {
    let Ok(spec) = std::env::var("VOICE_WORKER_FAULT") else {
        return false;
    };
    let Some((kind, at)) = spec.split_once('@') else {
        return false;
    };
    if at != stage {
        return false;
    }
    if !on_gpu && std::env::var_os("VOICE_WORKER_FAULT_GPU_ONLY").is_some() {
        return false;
    }
    if let Some(marker) = std::env::var_os("VOICE_WORKER_FAULT_ONCE") {
        if std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
            .is_err()
        {
            return false;
        }
    }
    eprintln!("injected fault: {kind} at {stage}");
    match kind {
        "abort" => std::process::abort(),
        // SAFETY: fait planter volontairement le worker avec une vraie écriture mémoire
        // invalide, comme le fait un pilote fautif : une violation d'accès (lever
        // SIGSEGV ne ferait que sortir avec le code 3).
        "segv" => unsafe {
            std::ptr::write_volatile(std::ptr::null_mut::<u32>(), 1);
            false
        },
        "hang" => loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        },
        "backend" => true,
        _ => false,
    }
}

#[cfg(not(debug_assertions))]
fn inject_fault(_stage: &str, _on_gpu: bool) -> bool {
    false
}

/// Les logs partent sur stderr en lignes `\x01LEVEL\ttarget\tmessage` ; le parent
/// les rejournalise au même niveau.
struct StderrLogger;

impl Log for StderrLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        let mut stderr = io::stderr().lock();
        for line in message.lines() {
            let _ = writeln!(
                stderr,
                "{LOG_LINE_PREFIX}{}\t{}\t{}",
                record.level(),
                record.target(),
                line
            );
        }
    }

    fn flush(&self) {
        let _ = io::stderr().flush();
    }
}

fn init_logger() {
    static LOGGER: StderrLogger = StderrLogger;
    let level = std::env::var(LOG_LEVEL_ENV)
        .ok()
        .and_then(|v| v.parse::<LevelFilter>().ok())
        .unwrap_or(LevelFilter::Info);
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(level);
    }
}

fn take_stdout_for_protocol() -> io::Result<File> {
    use std::os::windows::io::FromRawHandle;
    // Le code natif écrit via le fd 1 de la CRT : c'est donc lui qu'on redirige. Le
    // protocole utilise le handle OS derrière un duplicata CRT de l'original.
    // SAFETY: duplication de fd CRT ; le handle du duplicata appartient au File
    // pour le reste du processus.
    unsafe {
        let fd = libc::dup(1);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::dup2(2, 1) < 0 {
            return Err(io::Error::last_os_error());
        }
        let handle = libc::get_osfhandle(fd);
        if handle == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_handle(handle as _))
    }
}
