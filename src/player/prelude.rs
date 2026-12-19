//! Gemeinsame Imports des Player-Moduls.

pub(crate) use crate::log;
pub(crate) use anyhow::{anyhow, Context, Result};
pub(crate) use std::mem::size_of;
pub(crate) use std::path::{Path, PathBuf};
pub(crate) use std::sync::mpsc::{channel, Receiver, Sender};
pub(crate) use std::thread;
pub(crate) use std::thread::JoinHandle;
pub(crate) use std::sync::{Arc, Mutex};
pub(crate) use std::time::{Duration, Instant};
pub(crate) use windows::core::{GUID, Interface, IUnknown, PCWSTR, PROPVARIANT, PSTR};
pub(crate) use windows::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
pub(crate) use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0,
};
pub(crate) use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Multithread, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
pub(crate) use windows::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPause, waveOutPrepareHeader, waveOutReset,
    waveOutUnprepareHeader, waveOutWrite, HWAVEOUT, WAVEHDR, WAVEFORMATEX, CALLBACK_NULL,
    WAVE_FORMAT_PCM, WAVE_MAPPER,
};
pub(crate) use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFAttributes, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample,
    IMFSourceReader, MFAudioFormat_PCM, MFCreateAttributes, MFCreateDXGIDeviceManager,
    MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video,
    MFStartup, MFShutdown, MFVideoFormat_RGB32, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_PD_DURATION, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_DISABLE_DXVA,
    MF_SOURCE_READER_D3D_MANAGER, MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MFSTARTUP_FULL,
    MF_VERSION,
};
pub(crate) use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
