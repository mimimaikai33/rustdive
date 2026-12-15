//! `RustDive` — das Programm im App-Bundle.
//!
//! Es tut genau eine Sache: es laeuft als Dienst. Das ist Absicht. Eine
//! Menueleiste kommt spaeter oben drauf, aber der Grund fuer dieses Bundle ist
//! ein anderer, und er ist unangenehm:
//!
//! **Zwei Messungen sind daran gescheitert, dass es dieses Bundle nicht gab.**
//! Apple Speech verlangt eine Nutzungsbeschreibung, die nur in einem Bundle
//! steht — ein reines Kommandozeilenprogramm stirbt in der Freigabeabfrage.
//! Und die Latenz der Accessibility-Benachrichtigungen laesst sich nur messen,
//! wenn der Beobachter ein eigenes, signiertes Programm mit eigenem
//! Bedienungshilfen-Recht ist; aus dem Terminal erbt es das Recht des
//! Terminals, und das ist ein anderes Programm.
//!
//! Beides ist keine Frage von Rechenzeit, sondern von Identitaet. Deshalb
//! dieses Bundle, bevor irgendetwas anderes gebaut wird — nicht als
//! Verpackung fuer die Oberflaeche, sondern als Voraussetzung fuer die Zahlen.

fn main() -> std::process::ExitCode {
    if !rustdive::serve::serve() {
        return std::process::ExitCode::from(1);
    }
    std::process::ExitCode::SUCCESS
}
