//! Côté parent : [`EngineSupervisor`], l'unique propriétaire du processus worker
//! transcribe.cpp.
//!
//! Un thread propriétaire traite une file de commandes et détient l'unique
//! emplacement de worker, la spec du modèle chargé et l'éventuel flux actif :
//! « au plus un worker de modèle vivant » est donc garanti par construction. Les
//! commandes des appelants attendent leur tour ; attendre dans la file (ex. derrière
//! un chargement de modèle) n'est jamais un dépassement de délai. Seuls [`EngineSupervisor::cancel`]
//! et les sondes de périphériques contournent la file : une sonde lance son propre worker
//! éphémère, sans modèle, sur le thread de l'appelant, pour qu'un pilote GPU bloqué ne puisse pas retenir la dictée derrière lui.
//!
//! Un worker qui n'utilisera que le CPU démarre en CPU seul : il n'enregistre donc
//! jamais de backend GPU. Une seule règle décide : la spec qu'il charge demande
//! [`Backend::Cpu`] (choix de l'utilisateur, ou repli après un échec GPU), ou
//! l'hôte ne doit pas utiliser le GPU du tout.

use super::protocol::{
    encode_message, read_message, DeviceInfo, DeviceSelector, LoadedInfo, Request, Response,
};
use super::worker::LOG_LINE_PREFIX;
use super::{CPU_ONLY_FLAG, LOG_LEVEL_ENV, WORKER_FLAG};
use log::{debug, error, info, warn, Level};
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, BufRead, BufReader, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command as ProcessCommand, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use transcribe_cpp::{Backend, RunOptions, StreamOptions, StreamText, StreamUpdate, Transcript};

/// Lancement, init des backends et liste des périphériques (la liste ouvre d'abord le GPU).
const HELLO_TIMEOUT: Duration = Duration::from_secs(60);
/// Les chargements de modèle restent généreux : un chargement lent est lent, pas bloqué (#1841).
const LOAD_TIMEOUT: Duration = Duration::from_secs(180);
/// Plancher pour les appels de flux qui ne décodent rien (begin, reset).
const CALL_FLOOR: Duration = Duration::from_secs(30);
/// Le temps laissé à un worker pour sortir après la fermeture de son stdin, avant d'être tué.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// Lignes stderr natives conservées pour les rapports de plantage (un message
/// `GGML_ASSERT` arrive ici juste avant un abandon).
const STDERR_TAIL_LINES: usize = 64;
const SAMPLE_RATE: f64 = 16_000.0;

/// Le temps que peut prendre un travail de décodage avant que son worker soit
/// considéré comme bloqué, selon le périphérique où tourne le modèle. Sur un GPU,
/// un blocage est rattrapé (nouvel essai sur CPU) : il faut donc le détecter vite.
/// Sur CPU, un blocage n'est jamais réessayé : l'échéance décide seulement quand
/// abandonner. Une machine lente ne doit pas être prise pour une machine bloquée.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Deadlines {
    /// Plancher pour un feed ou un finalize de flux, pour que les tronçons de moins
    /// d'une seconde et les compilations de shaders au premier usage ne passent pas pour des blocages.
    call_floor: Duration,
    /// Plancher pour un run par lot. Un run a un coût fixe, quelle que soit la
    /// brièveté de l'extrait : Whisper encode toujours une fenêtre complète de 30 s,
    /// ce qui prend des secondes sur CPU, même pour un extrait de 1 s.
    run_floor: Duration,
    /// Le travail sur N secondes d'audio peut prendre jusqu'à ce multiple de N.
    audio_factor: f64,
}

const GPU_DEADLINES: Deadlines = Deadlines {
    call_floor: Duration::from_secs(30),
    run_floor: Duration::from_secs(60),
    audio_factor: 10.0,
};

/// Un seul feed ou finalize sur CPU peut dépasser largement 10 s, et un gros modèle
/// sur un CPU ancien tourne plus lentement que le temps réel.
const CPU_DEADLINES: Deadlines = Deadlines {
    call_floor: Duration::from_secs(120),
    run_floor: Duration::from_secs(300),
    audio_factor: 20.0,
};

impl Deadlines {
    fn for_device(on_gpu: bool) -> Self {
        if on_gpu {
            GPU_DEADLINES
        } else {
            CPU_DEADLINES
        }
    }

    /// Échéance du travail de flux sur `samples` d'audio à 16 kHz.
    fn audio(&self, samples: usize) -> Duration {
        self.call_floor.max(Duration::from_secs_f64(
            samples as f64 / SAMPLE_RATE * self.audio_factor,
        ))
    }

    /// Échéance d'un run par lot sur `samples` d'audio à 16 kHz.
    fn run(&self, samples: usize) -> Duration {
        self.run_floor.max(self.audio(samples))
    }
}

fn ms_to_samples(ms: i64) -> usize {
    (ms.max(0) as usize) * (SAMPLE_RATE as usize / 1000)
}

/// Ce qu'il faut charger. Le superviseur le garde pour remplacer un worker mort
/// de façon transparente.
#[derive(Debug, Clone)]
pub struct LoadSpec {
    pub path: PathBuf,
    pub backend: Backend,
    pub device: DeviceSelector,
}

impl LoadSpec {
    /// Un périphérique choisi explicitement (`--device-index`) ne se rabat jamais sur
    /// le CPU : ses échecs sont signalés, pas masqués.
    fn pinned(&self) -> bool {
        matches!(self.device, DeviceSelector::Index(_))
    }

    fn cpu_only(&self) -> bool {
        self.backend == Backend::Cpu
    }

    fn cpu(&self) -> Self {
        Self {
            path: self.path.clone(),
            backend: Backend::Cpu,
            device: DeviceSelector::Auto,
        }
    }
}

#[derive(Debug)]
pub enum EngineError {
    /// [`EngineSupervisor::cancel`] a arrêté le travail.
    Cancelled,
    /// Pas de modèle, une erreur de transcribe.cpp, ou une défaillance du worker
    /// impossible à rattraper.
    Failed(String),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Cancelled => f.write_str("transcription was cancelled"),
            EngineError::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for EngineError {}

/// Voir [`EngineSupervisor::cancel_mark`].
#[derive(Debug, Clone, Copy)]
pub struct CancelMark(u64);

/// Le résultat d'un feed de flux, transmis au callback du flux.
pub struct StreamProgress {
    pub update: StreamUpdate,
    /// Présent seulement quand le texte validé ou provisoire a changé.
    pub text: Option<StreamText>,
    /// Temps entre l'envoi de la trame au worker et sa réponse.
    pub elapsed: Duration,
}

pub struct Finalized {
    pub update: StreamUpdate,
    pub text: StreamText,
    /// La langue détectée par le modèle, quand elle est demandée.
    pub language: Option<String>,
    pub elapsed: Duration,
}

type Reply<T> = mpsc::Sender<T>;
type OnProgress = Box<dyn FnMut(StreamProgress) + Send>;

enum Command {
    Load(LoadSpec, Reply<Result<LoadedInfo, EngineError>>),
    Unload(Reply<()>),
    Transcribe {
        pcm: Vec<f32>,
        run: RunOptions,
        epoch: u64,
        reply: Reply<Result<Transcript, EngineError>>,
    },
    StreamBegin {
        active: ActiveStream,
        run: RunOptions,
        stream: StreamOptions,
        reply: Reply<Result<(), EngineError>>,
    },
    Feed {
        id: u64,
        pcm: Vec<f32>,
    },
    Finalize {
        id: u64,
        want_language: bool,
        epoch: u64,
        reply: Reply<Result<Option<Finalized>, EngineError>>,
    },
    StreamReset {
        id: u64,
    },
}

/// État lisible sans passer par la file.
#[derive(Default)]
struct Shared {
    /// Indique si cet hôte peut utiliser un GPU. Sinon, chaque worker est en
    /// CPU seul, sondes de périphériques comprises.
    gpu_allowed: bool,
    /// Un worker avec des backends GPU a planté ou s'est bloqué (init des backends, liste
    /// des périphériques, chargement du modèle ou inférence). Les modèles se chargent en
    /// workers CPU seul, et les périphériques ne sont plus listés, jusqu'à [`EngineSupervisor::retry_gpu`].
    gpu_unavailable: AtomicBool,
    /// Le modèle chargé (au sens logique : il reste chargé pendant que son worker est
    /// remplacé après un plantage ou une annulation).
    loaded: Mutex<Option<LoadedInfo>>,
    /// Les périphériques de calcul tels que listés en dernier par un worker ; `None` tant qu'aucun ne l'a fait.
    devices: Mutex<Option<Vec<DeviceInfo>>>,
    /// Tenu pendant toute une sonde de périphériques, pour que les appelants concurrents
    /// attendent cette sonde au lieu de lancer la leur.
    probing: Mutex<()>,
    /// Incrémenté par chaque [`EngineSupervisor::cancel`]. Le travail mis en file avant
    /// l'incrément compte comme annulé.
    cancel_epoch: AtomicU64,
    /// L'appel que le propriétaire attend, s'il y en a un. Une annulation le prend et tue
    /// son worker.
    in_flight: Mutex<Option<InFlight>>,
    /// Incrémenté par chaque [`EngineSupervisor::unload`] dès son appel, pour que le
    /// modèle passe aussitôt pour déchargé, même pendant que le déchargement attend son tour.
    unloads_requested: AtomicU64,
    next_id: AtomicU64,
}

impl Shared {
    /// Lance un worker sans modèle juste pour lister les périphériques. S'il peut utiliser
    /// le GPU et plante ou se bloque en le faisant, le GPU est marqué indisponible.
    fn probe_devices(&self) {
        let cpu_only = !self.gpu_allowed;
        match self.hello(cpu_only, true) {
            Ok(worker) => drop(worker),
            Err(failure) => {
                error!(
                    "Could not start a transcription worker to list compute devices: {}",
                    failure
                );
                if failure.worker_lost() && !cpu_only {
                    self.mark_gpu_unavailable(format!(
                        "a worker with GPU backends {failure} while listing compute devices"
                    ));
                }
            }
        }
    }

    /// Lance un worker et lui envoie le hello, en publiant sa liste de périphériques s'il
    /// en fournit une.
    fn hello(&self, cpu_only: bool, list_devices: bool) -> Result<Worker, Failure> {
        let mut worker = Worker::spawn(cpu_only).map_err(Failure::Spawn)?;
        match worker.call(&Request::Hello { list_devices }, None, HELLO_TIMEOUT)? {
            Response::Hello { devices } => {
                if let Some(devices) = devices {
                    self.set_devices(devices);
                }
                Ok(worker)
            }
            other => Err(unexpected(&other)),
        }
    }

    fn set_devices(&self, new: Vec<DeviceInfo>) {
        let mut current = lock(&self.devices);
        if let Some(old) = &*current {
            let identity = |d: &DeviceInfo| (d.key.clone(), d.index);
            if !old.iter().map(identity).eq(new.iter().map(identity)) {
                info!(
                    "transcribe-cpp compute devices changed: [{}]",
                    new.iter()
                        .map(|d| format!("{} ({})", d.name, d.kind))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
        *current = Some(new);
    }

    fn gpu_unavailable(&self) -> bool {
        self.gpu_unavailable.load(Ordering::Acquire)
    }

    /// `reason` est journalisé quand l'état change.
    fn mark_gpu_unavailable(&self, reason: impl fmt::Display) {
        if !self.gpu_unavailable.swap(true, Ordering::AcqRel) {
            warn!("Transcription GPU marked unavailable: {}", reason);
        }
    }

    fn epoch(&self) -> u64 {
        self.cancel_epoch.load(Ordering::SeqCst)
    }

    fn cancelled_since(&self, epoch: u64) -> bool {
        self.epoch() != epoch
    }

    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed) + 1
    }
}

struct InFlight {
    what: &'static str,
    control: Arc<Control>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Possède l'unique emplacement de worker transcribe.cpp. Peu coûteux à cloner.
#[derive(Clone)]
pub struct EngineSupervisor {
    commands: mpsc::Sender<Command>,
    shared: Arc<Shared>,
}

impl EngineSupervisor {
    /// Lance le thread propriétaire. Aucun worker ne tourne tant que rien n'en a besoin.
    /// Sans `gpu_allowed`, chaque worker est en CPU seul : aucun pilote GPU n'est
    /// jamais chargé.
    pub fn new(gpu_allowed: bool) -> Self {
        let (commands, queue) = mpsc::channel();
        let shared = Arc::new(Shared {
            gpu_allowed,
            ..Shared::default()
        });
        let owner = Owner {
            shared: Arc::clone(&shared),
            worker: None,
            spec: None,
            stream: None,
            unloads_done: 0,
            gpu_backend_error: false,
        };
        thread::Builder::new()
            .name("transcribe-engine".into())
            .spawn(move || owner.run(queue))
            .expect("failed to start the transcription engine thread");
        Self { commands, shared }
    }

    fn ask<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Option<T> {
        let (reply, answer) = mpsc::channel();
        self.commands.send(command(reply)).ok()?;
        answer.recv().ok()
    }

    /// Charge un modèle à la place du modèle actuel. L'ancien worker est entièrement
    /// sorti avant que le nouveau démarre : deux modèles ne sont jamais détenus en
    /// même temps.
    pub fn load(&self, spec: LoadSpec) -> Result<LoadedInfo, EngineError> {
        self.ask(|reply| Command::Load(spec, reply))
            .unwrap_or_else(|| Err(engine_stopped()))
    }

    /// Décharge le modèle, sans attendre. Il passe aussitôt pour déchargé et le
    /// déchargement est mis en file devant tout ce qui sera demandé ensuite : une nouvelle
    /// dictée met un nouveau chargement en file derrière lui et n'en est jamais affectée.
    /// [`Unloading::wait`] rend la main une fois le worker sorti.
    pub fn unload(&self) -> Unloading {
        let (reply, exited) = mpsc::channel();
        {
            let mut loaded = lock(&self.shared.loaded);
            self.shared.unloads_requested.fetch_add(1, Ordering::SeqCst);
            *loaded = None;
            if self.commands.send(Command::Unload(reply)).is_err() {
                return Unloading(None);
            }
        }
        Unloading(Some(exited))
    }

    /// Changement explicite d'accélérateur transcribe.cpp ou de périphérique GPU : oublie
    /// l'éventuel échec GPU, pour que le prochain chargement puisse de nouveau utiliser
    /// (et lister) le GPU. Un nouvel échec relève le drapeau.
    pub fn retry_gpu(&self, reason: &str) {
        if self.shared.gpu_unavailable.swap(false, Ordering::AcqRel) {
            info!("Transcription GPU no longer marked unavailable: {}", reason);
        }
    }

    /// Le modèle chargé. Un instantané ; n'attend jamais la file.
    pub fn loaded(&self) -> Option<LoadedInfo> {
        lock(&self.shared.loaded).clone()
    }

    /// Transcrit du PCM mono 16 kHz avec le modèle chargé. Un plantage ou un blocage du
    /// worker est réessayé une fois dans un nouveau worker (sur CPU s'il était sur le GPU).
    pub fn transcribe(&self, pcm: Vec<f32>, run: RunOptions) -> Result<Transcript, EngineError> {
        self.transcribe_since(self.cancel_mark(), pcm, run)
    }

    /// Un point d'annulation : chaque run qui le reçoit est annulé par tout
    /// [`cancel`](Self::cancel) postérieur à sa prise, pour que les runs qui composent
    /// une transcription (ses tronçons) s'arrêtent ensemble, même entre deux runs.
    pub fn cancel_mark(&self) -> CancelMark {
        CancelMark(self.shared.epoch())
    }

    /// [`transcribe`](Self::transcribe), annulé par toute annulation depuis `mark`.
    pub fn transcribe_since(
        &self,
        mark: CancelMark,
        pcm: Vec<f32>,
        run: RunOptions,
    ) -> Result<Transcript, EngineError> {
        let epoch = mark.0;
        self.ask(|reply| Command::Transcribe {
            pcm,
            run,
            epoch,
            reply,
        })
        .unwrap_or_else(|| Err(engine_stopped()))
    }

    /// Démarre un flux en direct sur le modèle chargé. `on_progress` tourne sur le
    /// thread propriétaire après chaque feed : il ne doit donc ni bloquer ni rappeler
    /// le superviseur.
    pub fn start_stream(
        &self,
        run: RunOptions,
        stream: StreamOptions,
        on_progress: impl FnMut(StreamProgress) + Send + 'static,
    ) -> Result<StreamHandle, EngineError> {
        let id = self.shared.next_id();
        // Le flux forme un seul travail annulable : une annulation à partir d'ici
        // arrête ses feeds et son finalize.
        let epoch = self.shared.epoch();
        let closed = Arc::new(AtomicBool::new(false));
        self.ask(|reply| Command::StreamBegin {
            active: ActiveStream {
                id,
                epoch,
                closed: Arc::clone(&closed),
                on_progress: Box::new(on_progress),
                pending_ms: 0,
            },
            run,
            stream,
            reply,
        })
        .unwrap_or_else(|| Err(engine_stopped()))?;
        Ok(StreamHandle {
            id,
            epoch,
            closed,
            commands: self.commands.clone(),
            finished: false,
        })
    }

    /// Arrête la transcription ou le flux en cours, et tout ce qui attend derrière
    /// en file. Contourne la file. Le worker qui fait le travail est tué : l'usage
    /// suivant en démarre un nouveau et recharge le modèle. Les chargements de modèle
    /// ne sont jamais annulés.
    pub fn cancel(&self) {
        self.shared.cancel_epoch.fetch_add(1, Ordering::SeqCst);
        // Prendre l'appel signale au propriétaire que son worker a été tué.
        if let Some(call) = lock(&self.shared.in_flight).take() {
            info!(
                "Cancelling the {} by stopping its worker (pid {})",
                call.what, call.control.pid
            );
            call.control.kill();
        }
    }

    /// Les périphériques de calcul, tels que listés par le dernier worker. Si aucun
    /// worker ne les a encore listés, lance un worker éphémère sur ce thread pour les
    /// lister. Il tourne à côté de tout worker de modèle, qu'il laisse tranquille. Pas
    /// tant que le GPU est marqué indisponible : cette sonde planterait ou se bloquerait
    /// de la même façon.
    pub fn devices(&self) -> Option<Vec<DeviceInfo>> {
        let _probing = lock(&self.shared.probing);
        if lock(&self.shared.devices).is_none() && !self.shared.gpu_unavailable() {
            self.shared.probe_devices();
        }
        lock(&self.shared.devices).clone()
    }
}

/// Un déchargement en cours ; voir [`EngineSupervisor::unload`].
pub struct Unloading(Option<mpsc::Receiver<()>>);

impl Unloading {
    /// Attend que le worker soit sorti (ex. avant de supprimer le fichier du modèle).
    pub fn wait(self) {
        if let Some(exited) = self.0 {
            let _ = exited.recv();
        }
    }
}

/// Un flux en direct dans le worker. Les feeds sont mis en file sans attendre, dans
/// l'ordre avec le finalize. Lâcher le handle sans finaliser réinitialise le flux.
pub struct StreamHandle {
    id: u64,
    /// Époque d'annulation au démarrage du flux.
    epoch: u64,
    /// Levé quand le handle est lâché ; partagé avec le propriétaire.
    closed: Arc<AtomicBool>,
    commands: mpsc::Sender<Command>,
    finished: bool,
}

impl StreamHandle {
    pub fn feed(&self, pcm: Vec<f32>) {
        let _ = self.commands.send(Command::Feed { id: self.id, pcm });
    }

    /// Vide le flux et renvoie son texte final. `Ok(None)` si le flux a été perdu
    /// ou a échoué ; il faut alors se rabattre sur la transcription par lot.
    /// `Err(Cancelled)` si [`EngineSupervisor::cancel`] l'a arrêté.
    pub fn finalize(mut self, want_language: bool) -> Result<Option<Finalized>, EngineError> {
        self.finished = true;
        let (reply, answer) = mpsc::channel();
        let command = Command::Finalize {
            id: self.id,
            want_language,
            epoch: self.epoch,
            reply,
        };
        if self.commands.send(command).is_err() {
            return Ok(None);
        }
        answer.recv().unwrap_or(Ok(None))
    }
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        if !self.finished {
            // Les feeds en file pour ce flux sont sautés à partir d'ici.
            self.closed.store(true, Ordering::Release);
            let _ = self.commands.send(Command::StreamReset { id: self.id });
        }
    }
}

fn engine_stopped() -> EngineError {
    EngineError::Failed("the transcription engine has stopped".to_string())
}

fn not_loaded() -> EngineError {
    EngineError::Failed("no transcription model is loaded".to_string())
}

/// Comment un appel au worker a échoué.
#[derive(Debug)]
enum Failure {
    /// Le processus worker n'a pas pu démarrer.
    Spawn(io::Error),
    /// transcribe.cpp a renvoyé une erreur ; le worker va bien.
    Remote(String),
    /// Le worker est sorti ou a planté. Porte le statut de sortie et sa dernière
    /// sortie native.
    Crashed(String),
    /// Le worker n'a pas répondu dans le délai et a été tué.
    Hung(Duration),
    /// transcribe.cpp a renvoyé une erreur de backend (ex. un périphérique GPU perdu). Le
    /// worker a répondu, mais son backend risque d'échouer à chaque run suivant.
    Backend(String),
    Cancelled,
}

impl Failure {
    /// Indique si le worker a disparu, ou si on ne peut plus lui confier un autre run.
    fn worker_lost(&self) -> bool {
        matches!(
            self,
            Failure::Crashed(_) | Failure::Hung(_) | Failure::Backend(_)
        )
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Spawn(e) => write!(f, "failed to start transcription worker: {e}"),
            Failure::Remote(message) => f.write_str(message),
            Failure::Crashed(detail) => write!(f, "transcription worker crashed ({detail})"),
            Failure::Hung(t) => write!(f, "transcription worker did not respond within {t:?}"),
            Failure::Backend(message) => write!(f, "transcription backend failed ({message})"),
            Failure::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl From<Failure> for EngineError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Cancelled => EngineError::Cancelled,
            other => EngineError::Failed(other.to_string()),
        }
    }
}

fn unexpected(response: &Response) -> Failure {
    Failure::Remote(format!(
        "unexpected transcription worker response: {response:?}"
    ))
}

// --- Thread propriétaire --------------------------------------------------

struct ActiveStream {
    id: u64,
    /// Époque d'annulation au démarrage du flux ; une annulation postérieure l'arrête.
    epoch: u64,
    /// Levé quand l'appelant lâche son handle.
    closed: Arc<AtomicBool>,
    on_progress: OnProgress,
    /// Audio reçu mais pas encore validé, que le finalize doit encore décoder ;
    /// dimensionne les échéances du feed et du finalize.
    pending_ms: i64,
}

struct Owner {
    shared: Arc<Shared>,
    /// L'unique emplacement de worker.
    worker: Option<Worker>,
    /// Le modèle demandé par l'app. Survit à son worker : après un plantage, un
    /// blocage ou une annulation, l'usage suivant lance un nouveau worker pour lui.
    spec: Option<LoadSpec>,
    stream: Option<ActiveStream>,
    /// Commandes de déchargement traitées, à comparer à [`Shared::unloads_requested`].
    unloads_done: u64,
    /// Une erreur de backend sur le GPU depuis son dernier run réussi. La première
    /// ne fait que relancer le worker sur le GPU : un périphérique perdu est souvent une
    /// réinitialisation ponctuelle du pilote qu'un nouveau processus ne voit pas. Une
    /// seconde marque le GPU indisponible, comme un plantage.
    gpu_backend_error: bool,
}

impl Owner {
    fn run(mut self, queue: mpsc::Receiver<Command>) {
        while let Ok(command) = queue.recv() {
            match command {
                Command::Load(spec, reply) => {
                    let _ = reply.send(self.load(spec));
                }
                Command::Unload(reply) => {
                    self.unload();
                    self.unloads_done += 1;
                    let _ = reply.send(());
                }
                Command::Transcribe {
                    pcm,
                    run,
                    epoch,
                    reply,
                } => {
                    let _ = reply.send(self.transcribe(&pcm, &run, epoch));
                }
                Command::StreamBegin {
                    active,
                    run,
                    stream,
                    reply,
                } => {
                    let _ = reply.send(self.stream_begin(active, &run, &stream));
                }
                Command::Feed { id, pcm } => self.feed(id, &pcm),
                Command::Finalize {
                    id,
                    want_language,
                    epoch,
                    reply,
                } => {
                    let _ = reply.send(self.finalize(id, want_language, epoch));
                }
                Command::StreamReset { id } => {
                    if self.stream.as_ref().is_some_and(|s| s.id == id) {
                        self.end_stream();
                    }
                }
            }
        }
        // Tous les handles ont disparu.
        self.unload();
    }

    fn load(&mut self, spec: LoadSpec) -> Result<LoadedInfo, EngineError> {
        self.unload();
        self.spec = Some(spec);
        let result = self.start();
        if result.is_err() {
            self.spec = None;
        }
        result
    }

    fn unload(&mut self) {
        // La sortie du worker termine tout flux ; inutile de le réinitialiser avant.
        self.stream = None;
        if let Some(worker) = self.worker.take() {
            let started = Instant::now();
            let pid = worker.control.pid;
            drop(worker);
            debug!(
                "Transcription worker (pid {}) stopped in {}ms",
                pid,
                started.elapsed().as_millis()
            );
        }
        self.spec = None;
        *lock(&self.shared.loaded) = None;
    }

    /// La spec qu'un nouveau worker doit charger : CPU tant que le GPU est marqué
    /// indisponible, sauf si le périphérique a été choisi explicitement.
    fn effective_spec(&self, spec: &LoadSpec) -> LoadSpec {
        if spec.pinned() || spec.cpu_only() || !self.shared.gpu_unavailable() {
            return spec.clone();
        }
        info!("Loading the transcription model on CPU: the GPU failed earlier");
        spec.cpu()
    }

    /// Indique si un worker pour `spec` n'enregistre que les backends CPU.
    fn cpu_only_worker(&self, spec: &LoadSpec) -> bool {
        spec.cpu_only() || !self.shared.gpu_allowed
    }

    /// Lance un worker pour `spec` et y charge le modèle. Un worker qui peut utiliser le
    /// GPU liste les périphériques dans son hello, ce qui tient la liste à jour (un
    /// GPU qui revient est simplement remarqué). Un worker CPU seul ne verrait que
    /// le CPU : il ne liste donc pas.
    fn start_worker(&self, spec: &LoadSpec) -> Result<(Worker, LoadedInfo), Failure> {
        let cpu_only = self.cpu_only_worker(spec);
        let mut worker = self.shared.hello(cpu_only, !cpu_only)?;
        let info = worker.load(spec)?;
        Ok((worker, info))
    }

    /// Lance un worker et y charge la spec actuelle. Si un worker avec des backends GPU
    /// est perdu en route (init des backends, liste des périphériques ou chargement),
    /// marque le GPU indisponible et réessaie une fois dans un worker CPU seul.
    fn start(&mut self) -> Result<LoadedInfo, EngineError> {
        let spec = self.spec.clone().ok_or_else(not_loaded)?;
        let started = Instant::now();
        let wanted = self.effective_spec(&spec);
        let (worker, info) = match self.start_worker(&wanted) {
            Ok(started) => started,
            Err(failure)
                if failure.worker_lost() && !self.cpu_only_worker(&wanted) && !wanted.pinned() =>
            {
                self.shared.mark_gpu_unavailable(format!(
                    "a worker for '{}' with GPU backends {}",
                    wanted.path.display(),
                    failure
                ));
                warn!("Retrying in a CPU-only worker");
                self.start_worker(&wanted.cpu())?
            }
            Err(failure) => return Err(failure.into()),
        };
        debug!(
            "Worker (pid {}) spawned and loaded the model in {}ms",
            worker.control.pid,
            started.elapsed().as_millis()
        );
        self.publish_loaded(&info);
        self.worker = Some(worker);
        Ok(info)
    }

    /// Signale le modèle comme chargé, sauf si un déchargement a été demandé depuis et
    /// attend encore dans la file.
    fn publish_loaded(&self, info: &LoadedInfo) {
        let mut loaded = lock(&self.shared.loaded);
        if self.shared.unloads_requested.load(Ordering::SeqCst) == self.unloads_done {
            *loaded = Some(info.clone());
        }
    }

    /// S'assure que l'emplacement contient un worker avec le modèle chargé, en lançant
    /// un nouveau worker si le dernier est mort ou a été annulé.
    fn ensure_worker(&mut self) -> Result<(), EngineError> {
        if self.worker.is_some() {
            return Ok(());
        }
        if self.spec.is_none() {
            return Err(not_loaded());
        }
        info!("Starting a fresh transcription worker for the loaded model");
        if let Err(e) = self.start() {
            // Impossible de ramener le modèle ; on le signale déchargé pour que l'usage
            // suivant le charge de zéro (et dise pourquoi il ne peut pas).
            self.spec = None;
            *lock(&self.shared.loaded) = None;
            return Err(e);
        }
        Ok(())
    }

    /// Lâche un worker qui a planté, s'est bloqué ou a subi une erreur de backend (son
    /// handle a déjà journalisé les détails et la sortie native). S'il était sur un GPU,
    /// marque le GPU indisponible pour que le worker suivant utilise le CPU, sauf après
    /// une première erreur de backend (voir [`Owner::gpu_backend_error`]). Renvoie
    /// s'il était sur un GPU.
    fn worker_lost(&mut self, during: &str, failure: &Failure) -> bool {
        // Lâcher le handle récupère le processus.
        let info = self.worker.take().and_then(|worker| worker.info.clone());
        let pinned = self.spec.as_ref().is_some_and(LoadSpec::pinned);
        match info {
            Some(info) if info.on_gpu => {
                if matches!(failure, Failure::Backend(_)) && !self.gpu_backend_error {
                    self.gpu_backend_error = true;
                    warn!(
                        "{failure} during {during} on GPU '{}' ({}); restarting the worker",
                        info.device, info.backend
                    );
                } else if !pinned {
                    self.shared.mark_gpu_unavailable(format!(
                        "{failure} during {during} on GPU '{}' ({})",
                        info.device, info.backend
                    ));
                }
                true
            }
            _ => false,
        }
    }

    /// Échéances pour le périphérique où tourne le modèle du worker actuel.
    fn deadlines(&self) -> Deadlines {
        Deadlines::for_device(self.worker_on_gpu())
    }

    fn worker_on_gpu(&self) -> bool {
        self.worker
            .as_ref()
            .and_then(|worker| worker.info.as_ref())
            .is_some_and(|info| info.on_gpu)
    }

    /// Un appel que [`EngineSupervisor::cancel`] peut arrêter. Renvoie
    /// `Cancelled` si une annulation est arrivée après `epoch`, quoi qu'ait dit le worker.
    fn call_work(
        &mut self,
        request: &Request,
        pcm: Option<&[f32]>,
        deadline: Duration,
        epoch: u64,
    ) -> Result<Response, Failure> {
        let worker = self.worker.as_mut().expect("caller ensured a worker");
        let frame = encode_request(request, pcm)?;
        let sent = {
            // Vérifie, envoie et publie sous le verrou que cancel() prend après
            // avoir incrémenté l'époque : soit ceci voit l'annulation et n'envoie
            // rien, soit l'annulation voit l'appel et tue son worker.
            let mut in_flight = lock(&self.shared.in_flight);
            if self.shared.cancelled_since(epoch) {
                return Err(Failure::Cancelled);
            }
            let sent = worker.control.send(frame);
            *in_flight = Some(InFlight {
                what: request_name(request),
                control: Arc::clone(&worker.control),
            });
            sent
        };
        let result = if sent {
            worker.wait(request, deadline)
        } else {
            Err(worker.died())
        };
        // Absent si cancel() a pris l'appel, ce qui veut dire qu'il a tué le worker
        // (peut-être juste après sa réponse).
        let killed = lock(&self.shared.in_flight).take().is_none();
        if killed || self.shared.cancelled_since(epoch) {
            if killed || result.as_ref().is_err_and(Failure::worker_lost) {
                // L'usage suivant lance un nouveau worker.
                self.worker = None;
            }
            return Err(Failure::Cancelled);
        }
        result
    }

    /// Un run a réussi ; une erreur de backend ultérieure sur le GPU est une nouvelle erreur.
    fn run_succeeded(&mut self) {
        if self.worker_on_gpu() {
            self.gpu_backend_error = false;
        }
    }

    /// Réessaie une fois après un plantage, un blocage ou une erreur de backend, sur CPU
    /// si c'est arrivé sur le GPU. Une première erreur de backend sur le GPU réessaie d'abord
    /// sur un nouveau worker GPU, sans consommer ce nouvel essai. Pas après un blocage ou une
    /// erreur de backend sur CPU, et jamais pour un périphérique choisi explicitement.
    fn transcribe(
        &mut self,
        pcm: &[f32],
        run: &RunOptions,
        epoch: u64,
    ) -> Result<Transcript, EngineError> {
        // Un flux laissé ouvert ferait refuser le run par le worker.
        self.end_stream();
        let request = Request::Run {
            options: run.clone(),
        };
        let mut retried = false;
        loop {
            if self.shared.cancelled_since(epoch) {
                return Err(EngineError::Cancelled);
            }
            // Une relance ici tourne sous l'échéance de chargement ; l'échéance propre
            // du run ne démarre qu'une fois le modèle chargé.
            self.ensure_worker()?;
            let deadline = self.deadlines().run(pcm.len());
            match self.call_work(&request, Some(pcm), deadline, epoch) {
                Ok(Response::Transcript(transcript)) => {
                    self.run_succeeded();
                    return Ok(transcript);
                }
                Ok(other) => return Err(unexpected(&other).into()),
                Err(failure) if failure.worker_lost() => {
                    let on_gpu = self.worker_lost("transcription", &failure);
                    let pinned = self.spec.as_ref().is_some_and(LoadSpec::pinned);
                    let failed_on_cpu =
                        !on_gpu && matches!(failure, Failure::Hung(_) | Failure::Backend(_));
                    // Encore permis après une première erreur de backend sur le GPU.
                    let fresh_gpu = on_gpu && !self.shared.gpu_unavailable();
                    if pinned || failed_on_cpu || (retried && !fresh_gpu) {
                        return Err(failure.into());
                    }
                    if fresh_gpu {
                        warn!("Retrying the transcription in a fresh GPU worker");
                    } else {
                        warn!("Retrying the transcription in a fresh worker");
                        retried = true;
                    }
                }
                Err(failure) => return Err(failure.into()),
            }
        }
    }

    fn stream_begin(
        &mut self,
        active: ActiveStream,
        run: &RunOptions,
        stream: &StreamOptions,
    ) -> Result<(), EngineError> {
        self.end_stream();
        if self.shared.cancelled_since(active.epoch) {
            return Err(EngineError::Cancelled);
        }
        self.ensure_worker()?;
        let worker = self.worker.as_mut().expect("worker was just ensured");
        let request = Request::StreamBegin {
            run: run.clone(),
            stream: stream.clone(),
        };
        match worker.call(&request, None, CALL_FLOOR) {
            Ok(Response::Ok) => {
                self.stream = Some(active);
                Ok(())
            }
            Ok(other) => Err(unexpected(&other).into()),
            Err(failure) => {
                if failure.worker_lost() {
                    self.worker_lost("stream start", &failure);
                }
                Err(failure.into())
            }
        }
    }

    /// Les feeds ne relancent jamais le worker (l'état du flux serait perdu) ; un
    /// flux perdu abandonne simplement le reste de ses trames et se finalise en
    /// `None`, et l'appelant se rabat sur le lot. Les feeds sont annulables comme
    /// tout autre travail de dictée.
    fn feed(&mut self, id: u64, pcm: &[f32]) {
        let Some(stream) = self.stream.as_ref().filter(|s| s.id == id) else {
            return;
        };
        // Sauté dès que l'appelant a lâché son handle ou annulé.
        if stream.closed.load(Ordering::Acquire)
            || self.shared.cancelled_since(stream.epoch)
            || self.worker.is_none()
        {
            return;
        }
        let epoch = stream.epoch;
        let deadline = self
            .deadlines()
            .audio(pcm.len() + ms_to_samples(stream.pending_ms));
        let started = Instant::now();
        match self.call_work(&Request::Feed, Some(pcm), deadline, epoch) {
            Ok(Response::Fed { update, text }) => {
                let Some(stream) = self.stream.as_mut() else {
                    return;
                };
                stream.pending_ms = pending_ms(&update);
                let progress = StreamProgress {
                    update,
                    text,
                    elapsed: started.elapsed(),
                };
                if catch_unwind(AssertUnwindSafe(|| (stream.on_progress)(progress))).is_err() {
                    error!("Live transcription callback panicked");
                }
            }
            Ok(other) => warn!("Stream feed failed: {}", unexpected(&other)),
            Err(Failure::Remote(message)) => warn!("Stream feed failed: {}", message),
            // Les feeds suivants sont sautés, et le finalize signale l'annulation.
            Err(Failure::Cancelled) => {}
            Err(failure) => {
                self.stream = None;
                self.worker_lost("stream feed", &failure);
            }
        }
    }

    fn finalize(
        &mut self,
        id: u64,
        want_language: bool,
        epoch: u64,
    ) -> Result<Option<Finalized>, EngineError> {
        // Vérifié en premier : un flux perdu à cause d'une annulation doit signaler
        // l'annulation, pas « aucun résultat », ce qui lancerait un run par lot.
        if self.shared.cancelled_since(epoch) {
            if self.stream.as_ref().is_some_and(|s| s.id == id) {
                self.end_stream();
            }
            return Err(EngineError::Cancelled);
        }
        let Some(stream) = self.stream.take_if(|s| s.id == id) else {
            // Perdu plus tôt (ou remplacé) : repli sur le lot.
            return Ok(None);
        };
        if self.worker.is_none() {
            return Ok(None);
        }
        let deadline = self.deadlines().audio(ms_to_samples(stream.pending_ms));
        let started = Instant::now();
        match self.call_work(&Request::Finalize { want_language }, None, deadline, epoch) {
            Ok(Response::Finalized {
                update,
                text,
                language,
            }) => {
                self.run_succeeded();
                Ok(Some(Finalized {
                    update,
                    text,
                    language,
                    elapsed: started.elapsed(),
                }))
            }
            Ok(other) => {
                error!("Stream finalize failed: {}", unexpected(&other));
                Ok(None)
            }
            Err(Failure::Cancelled) => {
                // Le finalize n'a peut-être jamais atteint le worker.
                self.reset_worker_stream();
                Err(EngineError::Cancelled)
            }
            Err(Failure::Remote(message)) => {
                error!("Stream finalize failed: {}", message);
                Ok(None)
            }
            Err(failure) => {
                self.worker_lost("stream finalize", &failure);
                Ok(None)
            }
        }
    }

    fn end_stream(&mut self) {
        if self.stream.take().is_some() {
            self.reset_worker_stream();
        }
    }

    fn reset_worker_stream(&mut self) {
        let Some(worker) = self.worker.as_mut() else {
            return;
        };
        match worker.call(&Request::StreamReset, None, CALL_FLOOR) {
            Ok(_) => {}
            // Attendu quand le flux s'est déjà terminé dans le worker.
            Err(Failure::Remote(message)) => debug!("Stream reset: {}", message),
            Err(failure) => {
                self.worker_lost("stream reset", &failure);
            }
        }
    }
}

fn pending_ms(update: &StreamUpdate) -> i64 {
    update
        .buffered_ms
        .max(update.input_received_ms - update.audio_committed_ms)
        .max(0)
}

// --- Handle du processus worker -------------------------------------------

/// Les parties d'un worker que d'autres threads touchent : sa file stdin et le
/// processus (pour le tuer). Chaque écriture passe par l'unique thread d'écriture :
/// une annulation ne peut donc jamais s'intercaler dans une grosse trame.
struct Control {
    pid: u32,
    child: Mutex<Child>,
    stdin: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
}

impl Control {
    fn send(&self, frame: Vec<u8>) -> bool {
        lock(&self.stdin)
            .as_ref()
            .is_some_and(|stdin| stdin.send(frame).is_ok())
    }

    /// Fermer stdin dit au worker de sortir (il se termine sur EOF).
    fn close_stdin(&self) {
        lock(&self.stdin).take();
    }

    fn kill(&self) {
        let _ = lock(&self.child).kill();
    }
}

/// Un processus worker, possédé par le thread du superviseur. Requête/réponse
/// stricte. Le lâcher ferme le stdin du worker, lui laisse [`SHUTDOWN_GRACE`]
/// pour sortir, le tue sinon, et le récupère : une fois lâché, le worker a
/// disparu.
struct Worker {
    control: Arc<Control>,
    responses: mpsc::Receiver<Response>,
    stderr_done: mpsc::Receiver<()>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    /// Défini une fois un modèle chargé.
    info: Option<LoadedInfo>,
}

impl Worker {
    /// Lance un processus worker. Un worker `cpu_only` n'enregistre jamais de backend
    /// GPU.
    fn spawn(cpu_only: bool) -> io::Result<Self> {
        // Sous `cargo test`, l'exe courant est le harnais de test ; les tests font
        // pointer ceci vers l'app compilée à la place.
        #[cfg(test)]
        let exe = PathBuf::from(
            std::env::var_os("VOICE_TRANSCRIBE_WORKER_EXE")
                .expect("set VOICE_TRANSCRIBE_WORKER_EXE"),
        );
        #[cfg(not(test))]
        let exe = worker_exe()?;
        let mut command = ProcessCommand::new(exe);
        command.arg(WORKER_FLAG);
        if cpu_only {
            command.arg(CPU_ONLY_FLAG);
        }
        command
            .env(LOG_LEVEL_ENV, log::max_level().as_str())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn()?;
        let pid = child.id();
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");

        let (stdin_tx, frames) = mpsc::channel();
        let (response_tx, responses) = mpsc::channel();
        let (stderr_done_tx, stderr_done) = mpsc::channel();
        #[cfg(test)]
        LIVE_WORKERS.fetch_add(1, Ordering::SeqCst);
        // Construit avant les threads, pour qu'un échec plus bas récupère quand même l'enfant.
        let worker = Worker {
            control: Arc::new(Control {
                pid,
                child: Mutex::new(child),
                stdin: Mutex::new(Some(stdin_tx)),
            }),
            responses,
            stderr_done,
            stderr_tail: Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_TAIL_LINES))),
            info: None,
        };

        thread::Builder::new()
            .name("transcribe-worker-in".into())
            .spawn(move || write_frames(stdin, frames))?;
        thread::Builder::new()
            .name("transcribe-worker-out".into())
            .spawn(move || read_responses(stdout, response_tx))?;
        // Toujours vider stderr : un tube plein bloquerait le worker.
        let tail = Arc::clone(&worker.stderr_tail);
        thread::Builder::new()
            .name("transcribe-worker-err".into())
            .spawn(move || {
                // Découpe sur les octets bruts : le code natif peut écrire du non-UTF-8 (ex. un
                // chemin dans la page de code ANSI de Windows), et `lines()` arrêterait
                // la boucle là, en perdant toutes les lignes suivantes, message d'abandon compris.
                for line in BufReader::new(stderr).split(b'\n') {
                    let Ok(line) = line else { break };
                    let line = String::from_utf8_lossy(&line);
                    let line = line.strip_suffix('\r').unwrap_or(&line).to_string();
                    forward_worker_log(&line);
                    let mut tail = lock(&tail);
                    if tail.len() == STDERR_TAIL_LINES {
                        tail.pop_front();
                    }
                    tail.push_back(line);
                }
                let _ = stderr_done_tx.send(());
            })?;

        debug!(
            "Started {}transcription worker (pid {})",
            if cpu_only { "CPU-only " } else { "" },
            pid
        );
        Ok(worker)
    }

    fn load(&mut self, spec: &LoadSpec) -> Result<LoadedInfo, Failure> {
        let request = Request::Load {
            path: spec.path.clone(),
            backend: spec.backend,
            device: spec.device.clone(),
        };
        match self.call(&request, None, LOAD_TIMEOUT)? {
            Response::Loaded(info) => {
                self.info = Some(info.clone());
                Ok(info)
            }
            other => Err(unexpected(&other)),
        }
    }

    /// Envoie une requête et attend sa réponse jusqu'à `deadline`. Atteindre
    /// l'échéance tue le worker ; après tout `Crashed`/`Hung`, le handle
    /// est mort et doit être lâché.
    fn call(
        &mut self,
        request: &Request,
        pcm: Option<&[f32]>,
        deadline: Duration,
    ) -> Result<Response, Failure> {
        if !self.control.send(encode_request(request, pcm)?) {
            return Err(self.died());
        }
        self.wait(request, deadline)
    }

    /// Attend la réponse à `request`, déjà envoyée.
    fn wait(&mut self, request: &Request, deadline: Duration) -> Result<Response, Failure> {
        match self.responses.recv_timeout(deadline) {
            Ok(Response::Error(message)) => Err(Failure::Remote(message)),
            Ok(Response::BackendError(message)) => Err(Failure::Backend(message)),
            Ok(response) => Ok(response),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.control.kill();
                let tail = self.native_tail();
                error!(
                    "Transcription worker (pid {}) did not answer {} within {:?}; killed it{}",
                    self.control.pid,
                    request_name(request),
                    deadline,
                    if tail.is_empty() {
                        String::new()
                    } else {
                        format!(". Native output before the hang:\n{}", tail.join("\n"))
                    }
                );
                Err(Failure::Hung(deadline))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(self.died()),
        }
    }

    /// Le stdout du worker s'est fermé : récupère son statut de sortie et sa dernière sortie.
    fn died(&mut self) -> Failure {
        // Laisse au thread stderr le temps d'attraper les dernières lignes (le message d'abandon).
        let _ = self.stderr_done.recv_timeout(Duration::from_secs(1));
        let status = {
            let mut child = lock(&self.control.child);
            match wait_exit(&mut child, Duration::from_secs(1)) {
                Some(status) => status.to_string(),
                None => {
                    let _ = child.kill();
                    "unresponsive after closing its output; killed".to_string()
                }
            }
        };
        let tail = self.native_tail();
        if tail.is_empty() {
            error!(
                "Transcription worker (pid {}) died: {}",
                self.control.pid, status
            );
        } else {
            error!(
                "Transcription worker (pid {}) died: {}. Native output before exit:\n{}",
                self.control.pid,
                status,
                tail.join("\n")
            );
        }
        Failure::Crashed(match tail.last() {
            Some(last) => format!("{status}: {last}"),
            None => status,
        })
    }

    /// Sortie native brute récente (les lignes de log du worker en sont exclues ; elles
    /// ont déjà été rejournalisées).
    fn native_tail(&self) -> Vec<String> {
        lock(&self.stderr_tail)
            .iter()
            .filter(|line| !line.starts_with(LOG_LINE_PREFIX))
            .cloned()
            .collect()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.control.close_stdin();
        let mut child = lock(&self.control.child);
        if wait_exit(&mut child, SHUTDOWN_GRACE).is_none() {
            warn!(
                "Transcription worker (pid {}) did not exit within {:?}; killing it",
                self.control.pid, SHUTDOWN_GRACE
            );
            let _ = child.kill();
            let _ = child.wait();
        }
        #[cfg(test)]
        LIVE_WORKERS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Attend jusqu'à `timeout` que `child` sorte. `None` s'il tourne encore
/// (ou si son statut est illisible).
fn wait_exit(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            _ => return None,
        }
    }
}

/// Processus workers lancés et pas encore récupérés. Chaque worker est récupéré quand
/// son handle est lâché : c'est donc exactement les processus workers encore vivants.
#[cfg(test)]
static LIVE_WORKERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// L'exécutable que lance un worker : toujours ce binaire même, pour que les deux
/// s'accordent sur le protocole et sur les bibliothèques de backend de transcribe.cpp.
/// Windows verrouille un exécutable en cours contre son remplacement.
#[cfg(not(test))]
fn worker_exe() -> io::Result<PathBuf> {
    std::env::current_exe()
}

fn encode_request(request: &Request, pcm: Option<&[f32]>) -> Result<Vec<u8>, Failure> {
    encode_message(request, pcm)
        .map_err(|e| Failure::Remote(format!("failed to encode request: {e}")))
}

fn write_frames(mut stdin: ChildStdin, frames: mpsc::Receiver<Vec<u8>>) {
    // Se termine quand le handle ferme stdin (le lâcher ici envoie EOF) ou que le
    // worker a disparu.
    for frame in frames {
        if stdin
            .write_all(&frame)
            .and_then(|()| stdin.flush())
            .is_err()
        {
            break;
        }
    }
}

fn read_responses(stdout: ChildStdout, responses: mpsc::Sender<Response>) {
    let mut stdout = BufReader::new(stdout);
    loop {
        match read_message::<Response>(&mut stdout) {
            Ok(Some((response, _))) => {
                if responses.send(response).is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(e) => {
                error!("Transcription worker protocol error: {}", e);
                break;
            }
        }
    }
}

fn request_name(request: &Request) -> &'static str {
    match request {
        Request::Hello { .. } => "hello",
        Request::Load { .. } => "model load",
        Request::Run { .. } => "transcription",
        Request::StreamBegin { .. } => "stream begin",
        Request::Feed => "stream feed",
        Request::Finalize { .. } => "stream finalize",
        Request::StreamReset => "stream reset",
    }
}

/// Rejournalise une ligne stderr du worker dans le parent. Les lignes structurées
/// gardent leur niveau ; tout le reste est de la sortie native brute.
fn forward_worker_log(line: &str) {
    const TARGET: &str = "transcribe_worker";
    if let Some(rest) = line.strip_prefix(LOG_LINE_PREFIX) {
        let mut parts = rest.splitn(3, '\t');
        if let (Some(level), Some(target), Some(message)) =
            (parts.next(), parts.next(), parts.next())
        {
            let level = level.parse::<Level>().unwrap_or(Level::Info);
            log::log!(target: TARGET, level, "[{}] {}", target, message);
            return;
        }
    }
    log::info!(target: TARGET, "{}", line);
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn deadlines_scale_with_the_audio_above_a_floor() {
        let gpu = Deadlines::for_device(true);
        assert_eq!(gpu, GPU_DEADLINES);
        assert_eq!(gpu.audio(0), gpu.call_floor);
        assert_eq!(gpu.audio(16_000 / 2), gpu.call_floor);
        assert_eq!(gpu.audio(16_000 * 5), Duration::from_secs(50));
        assert_eq!(gpu.run(16_000), gpu.run_floor);
        assert_eq!(gpu.run(16_000 * 10), Duration::from_secs(100));

        let cpu = Deadlines::for_device(false);
        assert_eq!(cpu, CPU_DEADLINES);
        assert_eq!(cpu.audio(16_000), cpu.call_floor);
        assert_eq!(cpu.audio(16_000 * 10), Duration::from_secs(200));
        assert_eq!(cpu.run(16_000 * 5), cpu.run_floor);
        assert_eq!(cpu.run(16_000 * 60), Duration::from_secs(1200));
        // Le CPU n'est jamais plus strict que le GPU.
        for secs in [0, 1, 5, 30, 120, 600] {
            assert!(cpu.audio(secs * 16_000) >= gpu.audio(secs * 16_000));
            assert!(cpu.run(secs * 16_000) >= gpu.run(secs * 16_000));
        }

        assert_eq!(ms_to_samples(1500), 24_000);
        assert_eq!(ms_to_samples(-5), 0);
    }
}

/// Vérifications de bout en bout avec un vrai worker et un vrai modèle. Les tests de
/// plantage et de blocage demandent un exe worker de debug (l'injection de fautes est
/// retirée de la release), et les tests de flux un modèle capable de streamer.
/// Lancer avec :
/// `VOICE_TRANSCRIBE_WORKER_EXE=target/debug/voice VOICE_TEST_MODEL=<gguf>
///  VOICE_TEST_WAV=<16 kHz mono wav> cargo test --lib engine_supervisor --
///  --ignored --nocapture --test-threads=1`
#[cfg(test)]
mod tests {
    use super::*;

    fn env_path(name: &str) -> PathBuf {
        PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("set {name}")))
    }

    fn test_pcm() -> Vec<f32> {
        crate::audio_toolkit::read_wav_samples(env_path("VOICE_TEST_WAV")).expect("read wav")
    }

    fn spec() -> LoadSpec {
        LoadSpec {
            path: env_path("VOICE_TEST_MODEL"),
            backend: Backend::Auto,
            device: DeviceSelector::Auto,
        }
    }

    /// Chaque worker lit les fautes à son lancement : il faut donc les définir avant le chargement.
    fn set_fault(fault: Option<&str>, gpu_only: bool) {
        let marker = std::env::temp_dir().join("voice-worker-fault-once");
        let _ = std::fs::remove_file(&marker);
        std::env::remove_var("VOICE_WORKER_FAULT_ONCE");
        std::env::remove_var("VOICE_WORKER_FAULT_GPU_ONLY");
        match fault {
            Some(fault) => {
                std::env::set_var("VOICE_WORKER_FAULT", fault);
                if gpu_only {
                    std::env::set_var("VOICE_WORKER_FAULT_GPU_ONLY", "1");
                } else {
                    std::env::set_var("VOICE_WORKER_FAULT_ONCE", marker);
                }
            }
            None => std::env::remove_var("VOICE_WORKER_FAULT"),
        }
    }

    /// Les workers vivants en ce moment.
    fn worker_count() -> usize {
        LIVE_WORKERS.load(Ordering::SeqCst)
    }

    /// Injecte des trames de 30 ms un peu plus vite que ne le ferait un micro.
    fn feed_paced(stream: &StreamHandle, pcm: &[f32]) {
        for frame in pcm.chunks(480) {
            stream.feed(frame.to_vec());
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn stream_all(
        engine: &EngineSupervisor,
        pcm: &[f32],
    ) -> Result<Option<Finalized>, EngineError> {
        let stream =
            engine.start_stream(RunOptions::default(), StreamOptions::default(), |_| {})?;
        feed_paced(&stream, pcm);
        stream.finalize(false)
    }

    /// Bloque jusqu'à ce que le propriétaire attende `what` (un [`request_name`]) dans
    /// le worker, pour qu'une annulation tombe sur ce travail plutôt qu'avant ou
    /// après, quelle que soit la vitesse du modèle.
    fn wait_in_flight(engine: &EngineSupervisor, what: &str) {
        let started = Instant::now();
        while !lock(&engine.shared.in_flight)
            .as_ref()
            .is_some_and(|call| call.what == what)
        {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "{what} never started"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// L'extrait de test répété jusqu'à au moins `secs` secondes.
    fn long_pcm(secs: usize) -> Vec<f32> {
        let clip = test_pcm();
        clip.repeat((secs * 16_000).div_ceil(clip.len()))
    }

    /// Jamais deux workers : un rechargement ou un déchargement a entièrement arrêté
    /// l'ancien worker avant que quoi que ce soit d'autre se produise.
    #[test]
    #[ignore]
    fn one_worker_at_a_time() {
        set_fault(None, false);
        let engine = EngineSupervisor::new(true);
        for _ in 0..3 {
            engine.load(spec()).unwrap();
            assert_eq!(worker_count(), 1);
        }
        engine.unload().wait();
        assert_eq!(worker_count(), 0);
        assert!(engine.loaded().is_none());
        // Une sonde de périphériques sans rien de chargé ne laisse aucun worker derrière elle.
        assert!(engine.devices().is_some());
        assert_eq!(worker_count(), 0);
    }

    /// Une annulation entre deux runs issus d'une même marque (deux tronçons d'une
    /// transcription) arrête le second ; une nouvelle marque fonctionne de nouveau.
    #[test]
    #[ignore]
    fn cancel_between_runs_stops_the_rest_of_the_mark() {
        set_fault(None, false);
        let engine = EngineSupervisor::new(true);
        engine.load(spec()).unwrap();
        let mark = engine.cancel_mark();
        engine
            .transcribe_since(mark, test_pcm(), RunOptions::default())
            .unwrap();
        engine.cancel();
        assert!(matches!(
            engine.transcribe_since(mark, test_pcm(), RunOptions::default()),
            Err(EngineError::Cancelled)
        ));
        engine
            .transcribe(test_pcm(), RunOptions::default())
            .unwrap();
    }

    /// Un plantage du worker en plein flux perd le flux ; le repli par lot tourne
    /// ensuite dans un nouveau worker.
    #[test]
    #[ignore]
    fn crash_mid_stream_falls_back_to_batch() {
        let pcm = test_pcm();
        set_fault(Some("abort@feed"), false);
        let engine = EngineSupervisor::new(true);
        engine.load(spec()).unwrap();
        assert!(stream_all(&engine, &pcm).unwrap().is_none());
        let t = Instant::now();
        let transcript = engine.transcribe(pcm, RunOptions::default()).unwrap();
        println!(
            "batch fallback after crash {:?} on '{}': {}",
            t.elapsed(),
            engine.loaded().unwrap().backend,
            transcript.text
        );
        assert!(engine.loaded().is_some());
        set_fault(None, false);
    }

    /// Un finalize bloqué est tué à son échéance (dimensionnée par l'audio en tampon,
    /// au moins le plancher d'appel du périphérique) et le repli par lot tourne dans un nouveau
    /// worker.
    #[test]
    #[ignore]
    fn hung_finalize_is_killed_and_recovers() {
        let pcm = test_pcm();
        set_fault(Some("hang@finalize"), false);
        let engine = EngineSupervisor::new(true);
        engine.load(spec()).unwrap();
        let t = Instant::now();
        assert!(stream_all(&engine, &pcm).unwrap().is_none());
        println!("stream + hung finalize gave up after {:?}", t.elapsed());
        let t = Instant::now();
        let transcript = engine.transcribe(pcm, RunOptions::default()).unwrap();
        println!(
            "batch fallback after hang {:?}: {}",
            t.elapsed(),
            transcript.text
        );
        set_fault(None, false);
    }

    /// Annuler le finalize d'un flux signale `Cancelled`, jamais « aucun résultat »
    /// (ce qui lancerait un run par lot), et l'usage suivant fonctionne.
    #[test]
    #[ignore]
    fn cancel_during_finalize_is_cancelled() {
        let pcm = test_pcm();
        set_fault(Some("hang@finalize"), false);
        let engine = EngineSupervisor::new(true);
        engine.load(spec()).unwrap();
        let stream = engine
            .start_stream(RunOptions::default(), StreamOptions::default(), |_| {})
            .unwrap();
        feed_paced(&stream, &pcm);
        let finalize = thread::spawn(move || stream.finalize(false));
        wait_in_flight(&engine, "stream finalize");
        let t = Instant::now();
        engine.cancel();
        let result = finalize.join().unwrap();
        println!("finalize cancelled {:?} after cancel()", t.elapsed());
        assert!(matches!(result, Err(EngineError::Cancelled)));
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(!engine.shared.gpu_unavailable());
        engine.transcribe(pcm, RunOptions::default()).unwrap();
        set_fault(None, false);
    }

    /// Annuler pendant un feed bloqué l'arrête aussitôt (pas à l'échéance du feed),
    /// saute les trames en file, et le finalize signale `Cancelled` même si le
    /// worker du flux a disparu.
    #[test]
    #[ignore]
    fn cancel_during_hung_feed_is_cancelled() {
        let pcm = test_pcm();
        set_fault(Some("hang@feed"), false);
        let engine = EngineSupervisor::new(true);
        engine.load(spec()).unwrap();
        let stream = engine
            .start_stream(RunOptions::default(), StreamOptions::default(), |_| {})
            .unwrap();
        feed_paced(&stream, &pcm);
        wait_in_flight(&engine, "stream feed");
        let t = Instant::now();
        engine.cancel();
        let result = stream.finalize(false);
        println!("hung feed cancelled {:?} after cancel()", t.elapsed());
        assert!(matches!(result, Err(EngineError::Cancelled)));
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(!engine.shared.gpu_unavailable());
        engine.transcribe(pcm, RunOptions::default()).unwrap();
        set_fault(None, false);
    }

    /// Un déchargement passe aussitôt pour effectué, même pendant qu'il attend derrière
    /// un run : une nouvelle dictée met donc en file un nouveau chargement au lieu de
    /// supposer le modèle présent.
    #[test]
    #[ignore]
    fn unload_reads_unloaded_at_once() {
        set_fault(None, false);
        let engine = EngineSupervisor::new(true);
        engine.load(spec()).unwrap();
        let run = {
            let engine = engine.clone();
            thread::spawn(move || engine.transcribe(long_pcm(60), RunOptions::default()))
        };
        wait_in_flight(&engine, "transcription");
        let unload = {
            let engine = engine.clone();
            thread::spawn(move || engine.unload().wait())
        };
        let t = Instant::now();
        while engine.loaded().is_some() {
            assert!(t.elapsed() < Duration::from_secs(1), "still reads loaded");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(lock(&engine.shared.in_flight).is_some(), "run still going");
        run.join().unwrap().unwrap();
        unload.join().unwrap();
        assert!(engine.loaded().is_none());
        assert_eq!(worker_count(), 0);
    }

    /// Un déchargement qui attend encore son tour ne peut pas affecter un chargement
    /// demandé après lui (un nouvel enregistrement juste après un déchargement
    /// "Immediately") : le modèle le plus récent finit chargé et utilisable.
    #[test]
    #[ignore]
    fn queued_unload_never_affects_a_later_load() {
        set_fault(None, false);
        let engine = EngineSupervisor::new(true);
        engine.load(spec()).unwrap();
        let run = {
            let engine = engine.clone();
            thread::spawn(move || engine.transcribe(long_pcm(60), RunOptions::default()))
        };
        wait_in_flight(&engine, "transcription");
        drop(engine.unload());
        assert!(
            engine.loaded().is_none(),
            "a new recording must see no model"
        );
        engine.load(spec()).unwrap();
        run.join().unwrap().unwrap();
        assert!(engine.loaded().is_some());
        assert_eq!(worker_count(), 1);
        engine
            .transcribe(test_pcm(), RunOptions::default())
            .unwrap();
    }

    /// Un plantage qui n'arrive que sur le GPU : la dictée réussit sur CPU,
    /// le GPU est marqué indisponible, et les chargements suivants utilisent le CPU.
    #[test]
    #[ignore]
    fn gpu_only_crash_recovers_on_cpu() {
        let pcm = test_pcm();
        set_fault(Some("abort@run"), true);
        let engine = EngineSupervisor::new(true);
        let info = engine.load(spec()).unwrap();
        assert!(info.on_gpu, "needs a GPU to test GPU-only faults");
        let transcript = engine
            .transcribe(pcm.clone(), RunOptions::default())
            .unwrap();
        println!("recovered on CPU: {}", transcript.text);
        assert!(engine.shared.gpu_unavailable());
        assert!(!engine.loaded().unwrap().on_gpu);
        let info = engine.load(spec()).unwrap();
        assert!(
            !info.on_gpu,
            "loads stay on CPU while the GPU is marked unavailable"
        );
        engine.transcribe(pcm, RunOptions::default()).unwrap();
        set_fault(None, false);
    }

    /// Une erreur de backend ponctuelle sur le GPU (un périphérique perdu que le pilote
    /// réinitialise ensuite) : le run est réessayé dans un nouveau worker sur le même GPU,
    /// et le GPU reste disponible.
    #[test]
    #[ignore]
    fn one_off_gpu_backend_error_retries_on_gpu() {
        let pcm = test_pcm();
        set_fault(Some("backend@run"), false);
        let engine = EngineSupervisor::new(true);
        let info = engine.load(spec()).unwrap();
        assert!(info.on_gpu, "needs a GPU to test GPU backend errors");
        let transcript = engine.transcribe(pcm, RunOptions::default()).unwrap();
        println!("recovered on a fresh GPU worker: {}", transcript.text);
        assert!(!engine.shared.gpu_unavailable());
        assert!(engine.loaded().unwrap().on_gpu);
        set_fault(None, false);
    }

    /// Une erreur de backend à chaque run GPU (périphérique ou pilote défaillant) : le
    /// nouveau worker GPU échoue aussi, la dictée réussit donc sur CPU et le
    /// GPU est marqué indisponible.
    #[test]
    #[ignore]
    fn persistent_gpu_backend_error_recovers_on_cpu() {
        let pcm = test_pcm();
        set_fault(Some("backend@run"), true);
        let engine = EngineSupervisor::new(true);
        let info = engine.load(spec()).unwrap();
        assert!(info.on_gpu, "needs a GPU to test GPU backend errors");
        let transcript = engine.transcribe(pcm, RunOptions::default()).unwrap();
        println!("recovered on CPU: {}", transcript.text);
        assert!(engine.shared.gpu_unavailable());
        assert!(!engine.loaded().unwrap().on_gpu);
        set_fault(None, false);
    }

    /// Un pilote GPU qui plante pendant l'enregistrement de son backend, avant le
    /// hello : seul un worker CPU seul y survit, c'est donc là que le modèle se
    /// charge. Le GPU est marqué indisponible, les chargements suivants restent en CPU seul et les
    /// périphériques ne sont plus sondés, jusqu'à « réessayer le GPU » (un changement de réglage).
    #[test]
    #[ignore]
    fn gpu_backend_init_crash_uses_cpu_only_worker() {
        let pcm = test_pcm();
        set_fault(Some("abort@init"), true);
        let engine = EngineSupervisor::new(true);
        let info = engine.load(spec()).unwrap();
        assert!(!info.on_gpu, "loaded on '{}'", info.backend);
        assert!(engine.shared.gpu_unavailable());
        assert!(engine.devices().is_none());
        engine.transcribe(pcm, RunOptions::default()).unwrap();
        // La faute se déclenche encore dans tout worker avec des backends GPU.
        assert!(!engine.load(spec()).unwrap().on_gpu);
        set_fault(None, false);
        engine.retry_gpu("test");
        assert!(engine.load(spec()).unwrap().on_gpu);
        assert!(engine.devices().is_some());
    }

    /// Avec l'accélérateur CPU, le worker de modèle est en CPU seul (une faute d'init
    /// réservée au GPU ne se déclenche jamais), et une sonde de périphériques tourne à côté
    /// de lui au lieu de l'arrêter.
    #[test]
    #[ignore]
    fn cpu_setting_uses_cpu_only_worker_and_probe_leaves_it_running() {
        let pcm = test_pcm();
        set_fault(Some("abort@init"), true);
        let engine = EngineSupervisor::new(true);
        let info = engine
            .load(LoadSpec {
                backend: Backend::Cpu,
                ..spec()
            })
            .unwrap();
        assert!(!info.on_gpu);
        assert!(!engine.shared.gpu_unavailable());
        set_fault(None, false);
        assert!(engine.devices().is_some());
        assert_eq!(worker_count(), 1);
        assert!(engine.loaded().is_some());
        engine.transcribe(pcm, RunOptions::default()).unwrap();
    }

    /// Un hôte qui ne doit pas utiliser le GPU : même un chargement `Auto` et la sonde de
    /// périphériques tournent en CPU seul, donc une faute d'init réservée au GPU ne se déclenche jamais.
    #[test]
    #[ignore]
    fn gpu_disallowed_host_never_registers_a_gpu_backend() {
        set_fault(Some("abort@init"), true);
        let engine = EngineSupervisor::new(false);
        let devices = engine.devices().expect("devices not listed");
        assert!(devices.iter().all(|d| !d.is_gpu()), "{devices:?}");
        assert!(!engine.load(spec()).unwrap().on_gpu);
        assert!(!engine.shared.gpu_unavailable());
        set_fault(None, false);
    }

    /// Le masque lui-même : un worker CPU seul n'enregistre aucun périphérique GPU, y
    /// compris ceux compilés en dur comme Metal.
    #[test]
    #[ignore]
    fn cpu_only_worker_lists_no_gpu() {
        set_fault(None, false);
        let mut worker = Worker::spawn(true).unwrap();
        let Ok(Response::Hello {
            devices: Some(devices),
        }) = worker.call(&Request::Hello { list_devices: true }, None, HELLO_TIMEOUT)
        else {
            panic!("no device list");
        };
        println!("CPU-only worker devices: {devices:?}");
        assert!(!devices.is_empty());
        assert!(devices.iter().all(|d| !d.is_gpu()));
    }

    /// Un périphérique explicite ne se rabat jamais sur le CPU.
    #[test]
    #[ignore]
    fn pinned_device_fails_loudly() {
        let pcm = test_pcm();
        set_fault(Some("abort@run"), true);
        let engine = EngineSupervisor::new(true);
        let devices = engine.devices().expect("devices not listed");
        let gpu = devices.iter().find(|d| d.is_gpu()).expect("needs a GPU");
        let info = engine
            .load(LoadSpec {
                device: DeviceSelector::Index(gpu.index.unwrap()),
                ..spec()
            })
            .unwrap();
        assert!(info.on_gpu);
        assert!(engine.transcribe(pcm, RunOptions::default()).is_err());
        assert!(!engine.shared.gpu_unavailable());
        set_fault(None, false);
    }

    /// Annulation en plein run : le run s'arrête rapidement, sans nouvel essai, le modèle
    /// passe toujours pour chargé, et le run suivant fonctionne dans un nouveau worker.
    #[test]
    #[ignore]
    fn cancel_stops_a_run() {
        let pcm = long_pcm(60);
        set_fault(None, false);
        let engine = EngineSupervisor::new(true);
        engine.load(spec()).unwrap();
        let run = {
            let engine = engine.clone();
            let pcm = pcm.clone();
            thread::spawn(move || engine.transcribe(pcm, RunOptions::default()))
        };
        wait_in_flight(&engine, "transcription");
        let t = Instant::now();
        engine.cancel();
        let result = run.join().unwrap();
        println!("cancelled {:?} after cancel()", t.elapsed());
        assert!(matches!(result, Err(EngineError::Cancelled)));
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(engine.loaded().is_some());
        assert!(!engine.shared.gpu_unavailable());
        let t = Instant::now();
        engine
            .transcribe(test_pcm(), RunOptions::default())
            .unwrap();
        println!("next run took {:?}", t.elapsed());
    }

    /// Annulation d'un run bloqué : tué aussitôt, pas de nouvel essai, pas de drapeau
    /// GPU, et le run suivant lance un nouveau worker.
    #[test]
    #[ignore]
    fn cancel_kills_a_hung_run() {
        let pcm = test_pcm();
        set_fault(Some("hang@run"), false);
        let engine = EngineSupervisor::new(true);
        engine.load(spec()).unwrap();
        let run = {
            let engine = engine.clone();
            let pcm = pcm.clone();
            thread::spawn(move || engine.transcribe(pcm, RunOptions::default()))
        };
        wait_in_flight(&engine, "transcription");
        // N'annule qu'une fois le worker réellement bloqué, pas en route vers le blocage.
        let marker = std::env::temp_dir().join("voice-worker-fault-once");
        while !marker.exists() {
            thread::sleep(Duration::from_millis(1));
        }
        let t = Instant::now();
        engine.cancel();
        let result = run.join().unwrap();
        println!("hung run cancelled {:?} after cancel()", t.elapsed());
        assert!(matches!(result, Err(EngineError::Cancelled)));
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(!engine.shared.gpu_unavailable());
        engine.transcribe(pcm, RunOptions::default()).unwrap();
        set_fault(None, false);
    }

    /// Un worker bloqué dans du code natif sort quand même quand son parent disparaît
    /// (stdin se ferme), sans être tué.
    #[test]
    #[ignore]
    fn hung_worker_exits_when_stdin_closes() {
        set_fault(Some("hang@run"), false);
        let mut worker = Worker::spawn(false).unwrap();
        worker
            .call(
                &Request::Hello {
                    list_devices: false,
                },
                None,
                HELLO_TIMEOUT,
            )
            .unwrap();
        let spec = spec();
        let load = Request::Load {
            path: spec.path,
            backend: spec.backend,
            device: spec.device,
        };
        worker.call(&load, None, LOAD_TIMEOUT).unwrap();
        let run = Request::Run {
            options: RunOptions::default(),
        };
        assert!(worker
            .control
            .send(encode_message(&run, Some(&test_pcm())).unwrap()));
        thread::sleep(Duration::from_secs(1));
        worker.control.close_stdin();
        let t = Instant::now();
        let status = loop {
            if let Some(status) = lock(&worker.control.child).try_wait().unwrap() {
                break status;
            }
            assert!(t.elapsed() < SHUTDOWN_GRACE, "worker outlived its stdin");
            thread::sleep(Duration::from_millis(10));
        };
        println!(
            "hung worker exited {:?} after stdin closed: {status}",
            t.elapsed()
        );
        assert!(status.success());
        set_fault(None, false);
    }
}
