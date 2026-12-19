//! Gemeinsame Imports der Capture-Untermodule.

pub use crate::config::Config;
pub use crate::encoder::{RawVideoFrame, VideoSample};
pub use crate::engine::EngineEvent;
pub(crate) use crate::log;
pub use anyhow::{anyhow, bail, Context, Result};
pub use std::path::PathBuf;
pub use std::sync::atomic::{AtomicBool, Ordering};
pub use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError};
pub use std::sync::{Arc, Mutex};
pub use std::thread::{self, JoinHandle};
pub use std::time::Duration;
pub use std::mem::ManuallyDrop;
pub use windows::core::{factory, Interface, IInspectable};
pub use windows::Foundation::{EventRegistrationToken, TypedEventHandler};
pub use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
pub use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
pub use windows::Graphics::DirectX::DirectXPixelFormat;
pub use windows::Graphics::SizeInt32;
pub use windows::Win32::Foundation::{BOOL, HMODULE, HWND, LPARAM, RECT};
pub use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
pub use windows::Win32::Graphics::Direct3D11::*;
pub use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC};
pub use windows::Win32::Graphics::Dxgi::IDXGIDevice;
pub use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
pub use windows::Win32::Media::MediaFoundation::{
    IMFMediaBuffer, IMFSample, MFCreateMemoryBuffer, MFCreateSample,
};
pub use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
pub use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
pub use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
