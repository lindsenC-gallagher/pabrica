//! Windows Hello: asks the person at the PC to prove it is them.

/// The answer. Only `Verified` lets a secret out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    Verified,
    NoDevice,
    NotSetUp,
    Policy,
    Busy,
    TooManyTries,
    Cancelled,
    /// Any other answer, or an error from Windows.
    Unclear,
}

impl Presence {
    /// Why there is no yes, in words for the dialog.
    pub fn why_not(self) -> &'static str {
        match self {
            Presence::Verified => "",
            Presence::NoDevice => {
                "Windows Hello found no face, fingerprint or PIN sign-in on this PC."
            }
            Presence::NotSetUp => {
                "Windows Hello is not set up. Set it up in Windows Settings, Accounts, Sign-in options."
            }
            Presence::Policy => "Your organisation's policy turns Windows Hello off for apps.",
            Presence::Busy => "Windows Hello is busy. Try again in a moment.",
            Presence::TooManyTries => "Too many tries. Lock and unlock Windows, then try again.",
            Presence::Cancelled => "Windows Hello was cancelled.",
            Presence::Unclear => "Windows Hello could not check it is you.",
        }
    }
}

/// A trait so that no test ever shows a real prompt.
pub trait Hello: Send + Sync {
    /// Whether a check could work, without showing anything. `Err` says why not.
    fn available(&self) -> Result<(), String>;
    /// Shows the prompt over `window` (an HWND) and waits for the answer.
    fn ask(&self, window: Option<isize>, message: &str) -> Presence;
}

/// The real one. On macOS and Linux it always says no.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemHello;

#[cfg(not(windows))]
impl Hello for SystemHello {
    fn available(&self) -> Result<(), String> {
        Err(
            "Secrets can be exported on Windows only, because Windows Hello checks it is you."
                .into(),
        )
    }

    fn ask(&self, _: Option<isize>, _: &str) -> Presence {
        Presence::NoDevice
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows::Security::Credentials::UI::{
        UserConsentVerificationResult as Answer, UserConsentVerifier,
        UserConsentVerifierAvailability as Ready,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    use windows::core::{HSTRING, factory};
    use windows_future::IAsyncOperation;

    pub(super) fn ready(r: Ready) -> Presence {
        match r {
            Ready::Available => Presence::Verified,
            Ready::DeviceNotPresent => Presence::NoDevice,
            Ready::NotConfiguredForUser => Presence::NotSetUp,
            Ready::DisabledByPolicy => Presence::Policy,
            Ready::DeviceBusy => Presence::Busy,
            _ => Presence::Unclear,
        }
    }

    pub(super) fn answer(r: Answer) -> Presence {
        match r {
            Answer::Verified => Presence::Verified,
            Answer::DeviceNotPresent => Presence::NoDevice,
            Answer::NotConfiguredForUser => Presence::NotSetUp,
            Answer::DisabledByPolicy => Presence::Policy,
            Answer::DeviceBusy => Presence::Busy,
            Answer::RetriesExhausted => Presence::TooManyTries,
            Answer::Canceled => Presence::Cancelled,
            _ => Presence::Unclear,
        }
    }

    impl Hello for SystemHello {
        fn available(&self) -> Result<(), String> {
            let p = UserConsentVerifier::CheckAvailabilityAsync()
                .and_then(|op| op.join())
                .map_or(Presence::Unclear, ready);
            if p == Presence::Verified {
                return Ok(());
            }
            // SAFETY: a plain call with a constant.
            let remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
            let hint = if remote {
                " It often does not work over Remote Desktop: try at the PC itself."
            } else {
                ""
            };
            Err(format!("{}{hint}", p.why_not()))
        }

        fn ask(&self, window: Option<isize>, message: &str) -> Presence {
            // Without its window the prompt could open behind the app.
            let Some(window) = window else {
                return Presence::Unclear;
            };
            let ask = || {
                let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
                // SAFETY: Windows checks the handle; a closed window gives an error.
                let op: IAsyncOperation<Answer> = unsafe {
                    interop.RequestVerificationForWindowAsync(
                        HWND(window as *mut _),
                        &HSTRING::from(message),
                    )
                }?;
                op.join()
            };
            ask().map_or(Presence::Unclear, answer)
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows::Security::Credentials::UI::{
        UserConsentVerificationResult as Answer, UserConsentVerifierAvailability as Ready,
    };

    #[test]
    fn only_verified_is_a_yes_and_every_other_answer_says_why() {
        let all: Vec<Presence> = (0..=9).map(|n| win::answer(Answer(n))).collect();
        assert_eq!(
            all[..7],
            [
                Presence::Verified,
                Presence::NoDevice,
                Presence::NotSetUp,
                Presence::Policy,
                Presence::Busy,
                Presence::TooManyTries,
                Presence::Cancelled,
            ]
        );
        assert!(all[7..].iter().all(|p| *p == Presence::Unclear));
        assert!(all[1..].iter().all(|p| !p.why_not().is_empty()));
        assert_eq!(win::ready(Ready(99)), Presence::Unclear);
        assert_eq!(win::ready(Ready::DisabledByPolicy), Presence::Policy);
    }

    #[test]
    fn no_window_means_no_prompt_and_no_yes() {
        assert_eq!(SystemHello.ask(None, "x"), Presence::Unclear);
    }
}
