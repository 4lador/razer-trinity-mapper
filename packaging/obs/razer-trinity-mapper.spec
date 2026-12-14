Name:           razer-trinity-mapper
Version:        0.4.0
Release:        1%{?dist}
Summary:        Razer Naga Trinity 12-button remapper for Linux

License:        GPL-3.0-or-later
URL:            https://github.com/4lador/razer-trinity-mapper
Source0:        %{name}-%{version}.tar.gz
Source1:        vendor.tar.zst

BuildRequires:  cargo
BuildRequires:  pkgconfig(xkbcommon)
%{!?_udevrulesdir: %global _udevrulesdir %{_prefix}/lib/udev/rules.d}
%{!?_sysusersdir: %global _sysusersdir %{_prefix}/lib/sysusers.d}
%{!?_userunitdir: %global _userunitdir %{_prefix}/lib/systemd/user}
ExclusiveArch:  x86_64

%description
Remap the 12 side buttons of the Razer Naga Trinity to keyboard keys at
the kernel level (evdev grab + uinput injection). Includes an Iced GUI,
a headless daemon started at login and a CLI (trinity-ctl).

%prep
%autosetup -n %{name}-%{version} -a1

%build
cargo build --release --offline --frozen

%install
install -Dm755 target/release/trinity-daemon %{buildroot}%{_bindir}/trinity-daemon
install -Dm755 target/release/trinity-gui   %{buildroot}%{_bindir}/trinity-gui
install -Dm755 target/release/trinity-ctl   %{buildroot}%{_bindir}/trinity-ctl
install -Dm644 packaging/60-trinity-mapper.rules \
    %{buildroot}%{_udevrulesdir}/60-trinity-mapper.rules
install -Dm644 packaging/sysusers.d/trinity-mapper.conf \
    %{buildroot}%{_sysusersdir}/trinity-mapper.conf
install -Dm644 packaging/trinity-mapper-system.service \
    %{buildroot}%{_userunitdir}/trinity-mapper.service
install -Dm644 packaging/razer-trinity-mapper.desktop \
    %{buildroot}%{_datadir}/applications/razer-trinity-mapper.desktop
install -Dm644 packaging/icons/hicolor/256x256/apps/razer-trinity-mapper.png \
    %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/razer-trinity-mapper.png
install -Dm644 packaging/icons/hicolor/128x128/apps/razer-trinity-mapper.png \
    %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/razer-trinity-mapper.png
install -Dm644 packaging/icons/hicolor/48x48/apps/razer-trinity-mapper.png \
    %{buildroot}%{_datadir}/icons/hicolor/48x48/apps/razer-trinity-mapper.png
install -Dm644 packaging/icons/hicolor/32x32/apps/razer-trinity-mapper.png \
    %{buildroot}%{_datadir}/icons/hicolor/32x32/apps/razer-trinity-mapper.png
install -Dm644 packaging/icons/hicolor/24x24/apps/razer-trinity-mapper.png \
    %{buildroot}%{_datadir}/icons/hicolor/24x24/apps/razer-trinity-mapper.png
install -Dm644 packaging/icons/hicolor/16x16/apps/razer-trinity-mapper.png \
    %{buildroot}%{_datadir}/icons/hicolor/16x16/apps/razer-trinity-mapper.png

%files
%license LICENSE
%{_bindir}/trinity-daemon
%{_bindir}/trinity-gui
%{_bindir}/trinity-ctl
%{_udevrulesdir}/60-trinity-mapper.rules
%{_sysusersdir}/trinity-mapper.conf
%{_userunitdir}/trinity-mapper.service
%{_datadir}/applications/razer-trinity-mapper.desktop
%{_datadir}/icons/hicolor/256x256/apps/razer-trinity-mapper.png
%{_datadir}/icons/hicolor/128x128/apps/razer-trinity-mapper.png
%{_datadir}/icons/hicolor/48x48/apps/razer-trinity-mapper.png
%{_datadir}/icons/hicolor/32x32/apps/razer-trinity-mapper.png
%{_datadir}/icons/hicolor/24x24/apps/razer-trinity-mapper.png
%{_datadir}/icons/hicolor/16x16/apps/razer-trinity-mapper.png

%changelog
