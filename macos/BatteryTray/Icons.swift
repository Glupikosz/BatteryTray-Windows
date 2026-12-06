import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// The kinds a device can be given by hand in its menu, in the row's order (reading::DeviceKind::PICKED), and their
/// numbers in the texts ("kind.0" Headset ... "kind.6" Tablet)
private let pickedKinds = ["headset", "mouse", "keyboard", "gamepad"]
private let kindNumbers = ["headset": 0, "mouse": 1, "keyboard": 2, "gamepad": 3, "other": 4, "phone": 5, "tablet": 6]

/// The "Icon" block of a device's menu: headset, mouse, keyboard, gamepad; after a line the device's own picture, when
/// it has one, and ＋, which opens the open panel to pick a picture file. The one that stands for the device is in the
/// accent color with a thin ring; a device that says it is a phone or a tablet has none of them marked. A click picks
/// and closes the menu, as "Pin" does; ↺ next to the title goes back to the automatic icon and drops the picture.
/// With the keyboard (Tab reaches the row when keyboard navigation is on): ← → along the row, space to pick.
struct IconChoice: View {
    @EnvironmentObject var model: AppModel
    let device: Device
    let close: () -> Void
    @FocusState private var focus: Cell?

    enum Cell: Hashable {
        case kind(Int), picture, add
    }

    private var pictured: Bool { device.picture != nil }
    private var cells: [Cell] {
        pickedKinds.indices.map(Cell.kind) + (device.ownPicture != nil ? [.picture] : []) + [.add]
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text(model.t("icon.header"))
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(.secondary)
                Spacer()
                if device.customIcon {
                    let own = model.t("kind.\(kindNumbers[device.ownKind] ?? 4)").lowercased()
                    Button {
                        close()
                        model.send(["cmd": "icon_reset", "id": device.id])
                    } label: {
                        Image(systemName: "arrow.uturn.backward")
                            .font(.system(size: 11, weight: .semibold))
                            .frame(width: 22, height: 22)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(CellStyle(chosen: false))
                    .foregroundStyle(.secondary)
                    .help("\(model.t("icon.reset")): \(own)")
                    .accessibilityLabel("\(model.t("icon.reset")): \(own)")
                }
            }
            .frame(height: 24)
            .padding(.leading, 8)
            .padding(.trailing, 4)
            HStack(spacing: 4) {
                ForEach(pickedKinds.indices, id: \.self) { i in
                    let chosen = !pictured && device.kind == pickedKinds[i]
                    let name = model.t("kind.\(i)")
                    Button {
                        close()
                        model.send(["cmd": "icon_kind", "id": device.id, "kind": pickedKinds[i]])
                    } label: {
                        Image(systemName: symbol(pickedKinds[i]))
                            .font(.system(size: 15))
                            .frame(width: 36, height: 28)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(CellStyle(chosen: chosen))
                    .focused($focus, equals: .kind(i))
                    .help(name)
                    .accessibilityLabel("\(model.t("icon.header")), \(name)")
                    .accessibilityAddTraits(chosen ? .isSelected : [])
                }
                Rectangle()
                    .fill(Color(nsColor: .separatorColor))
                    .frame(width: 1, height: 18)
                    .padding(.horizontal, 3)
                if let own = device.ownPicture {
                    let name = device.ownPictureName ?? ""
                    Button {
                        close()
                        model.send(["cmd": "icon_picture", "id": device.id])
                    } label: {
                        DeviceGlyph(kind: device.kind, picture: own, size: 16)
                            .frame(width: 36, height: 28)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(CellStyle(chosen: pictured))
                    .focused($focus, equals: .picture)
                    .help(name)
                    .accessibilityLabel("\(model.t("icon.own")): \(name)")
                    .accessibilityAddTraits(pictured ? .isSelected : [])
                }
                Button {
                    close()
                    let id = device.id
                    // Once the menu has gone: the panel is a sheet of the device window
                    DispatchQueue.main.async { IconPicker.choose(for: id, model: model) }
                } label: {
                    Image(systemName: "photo.badge.plus")
                        .font(.system(size: 15))
                        .frame(width: 36, height: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(CellStyle(chosen: false))
                .focused($focus, equals: .add)
                .help(model.t("icon.file"))
                .accessibilityLabel(model.t("icon.file"))
            }
            .padding(.horizontal, 8)
            .padding(.bottom, 4)
            .onMoveCommand { direction in
                guard let at = focus.flatMap(cells.firstIndex) else { return }
                switch direction {
                case .left: focus = cells[max(0, at - 1)]
                case .right: focus = cells[min(cells.count - 1, at + 1)]
                default: break
                }
            }
        }
    }

    /// A cell of the row: under the pointer a faint fill; the chosen one in the accent color, on its tint, with a
    /// thin ring of it.
    struct CellStyle: ButtonStyle {
        let chosen: Bool

        func makeBody(configuration: Configuration) -> some View {
            Cell(configuration: configuration, chosen: chosen)
        }

        private struct Cell: View {
            let configuration: Configuration
            let chosen: Bool
            @StateObject private var hovering = Local(false)

            var body: some View {
                let lit = hovering.value || configuration.isPressed
                configuration.label
                    .foregroundStyle(chosen ? Color.accentColor : Color.primary)
                    .background(
                        RoundedRectangle(cornerRadius: 6)
                            .fill(chosen ? Color.accentColor.opacity(lit ? 0.22 : 0.15)
                                         : Color.primary.opacity(lit ? 0.08 : 0))
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 6)
                            .strokeBorder(chosen ? Color.accentColor.opacity(0.7) : Color.clear, lineWidth: 1)
                    )
                    .onHover { hovering.value = $0 }
            }
        }
    }
}

/// ＋ in a device's menu: the system's open panel as a sheet of the device window, as for a sound of one's own. Only
/// pictures can be chosen (other files are dimmed); under the files, how the one chosen looks in the window, in the
/// menu bar and in the reminder. A file too big or that doesn't open as a picture says why there instead, and
/// "Choose" then has the panel say it again in its alert and stay open; the icon is as it was. A file can be dragged
/// from Finder into the panel too.
@MainActor
final class IconPicker: NSObject, NSOpenSavePanelDelegate {
    private static var open: IconPicker?
    private let panel = NSOpenPanel()
    private let preview: IconPreviewState
    private let model: AppModel
    private let id: String

    static func choose(for id: String, model: AppModel) {
        guard open == nil else { return }
        let picker = IconPicker(id: id, model: model)
        open = picker
        picker.run()
    }

    private init(id: String, model: AppModel) {
        self.id = id
        self.model = model
        var devices: [Device] = []
        if let lists = model.snapshot?.devices {
            devices = lists.pinned + lists.connected + lists.offline + lists.hidden
        }
        let device = devices.first { $0.id == id }
        preview = IconPreviewState(kind: device?.kind ?? "other")
        super.init()
    }

    private func run() {
        panel.allowedContentTypes = Pictures.types
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.prompt = model.t("sounds.choose")
        panel.delegate = self
        let view = NSHostingView(rootView: IconPreview(state: preview).environmentObject(model))
        view.frame = NSRect(origin: .zero, size: IconPreview.size)
        panel.accessoryView = view
        panel.isAccessoryViewDisclosed = true
        let done: (NSApplication.ModalResponse) -> Void = { [self] response in
            MainActor.assumeIsolated {
                if response == .OK, let url = panel.url {
                    model.send(["cmd": "icon_add", "id": id, "path": url.path])
                }
                IconPicker.open = nil
            }
        }
        if let window = AppDelegate.shared?.deviceWindow {
            panel.beginSheetModal(for: window, completionHandler: done)
        } else {
            done(panel.runModal())
        }
    }

    nonisolated func panelSelectionDidChange(_ sender: Any?) {
        MainActor.assumeIsolated {
            preview.show(panel.url, model: model)
        }
    }

    /// "Choose" on a file the app can't take: the panel shows the reason in its alert and stays open.
    nonisolated func panel(_ sender: Any, validate url: URL) throws {
        guard case .refused(let problem) = Pictures.check(url) else { return }
        let (title, text) = MainActor.assumeIsolated { (model.t(problem), model.t("icon.error.text")) }
        throw NSError(domain: "BatteryTray", code: 1, userInfo: [
            NSLocalizedDescriptionKey: title,
            NSLocalizedRecoverySuggestionErrorKey: text,
        ])
    }
}

/// What the open panel's preview shows: nothing chosen yet, the picture chosen, or why the file won't do.
@MainActor
final class IconPreviewState: ObservableObject {
    /// The device's kind: the menu bar tile has a device of another kind beside it
    let kind: String
    /// The picture, its file's name and "256 × 256 · 18 KB"
    @Published var chosen: (image: NSImage, file: String, info: String)?
    /// "panorama.tiff — 140 MB" and why it won't do
    @Published var problem: (file: String, text: String)?

    init(kind: String) {
        self.kind = kind
    }

    func show(_ url: URL?, model: AppModel) {
        guard let url, !url.hasDirectoryPath else {
            (chosen, problem) = (nil, nil)
            return
        }
        let bytes = Int64((try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0)
        let size = ByteCountFormatter.string(fromByteCount: bytes, countStyle: .file)
        switch Pictures.check(url) {
        case .picture(let image):
            let (w, h) = Pictures.pixelSize(url) ?? (Int(image.size.width.rounded()), Int(image.size.height.rounded()))
            (chosen, problem) = ((image, url.lastPathComponent, "\(w) × \(h) · \(size)"), nil)
        case .refused(let key):
            (chosen, problem) = (nil, ("\(url.lastPathComponent) — \(size)", model.t(key)))
        }
    }
}

/// The open panel's accessory: the file's name and size, and the picture as the device window, the menu bar and the
/// reminder will show it, in the panel's appearance.
struct IconPreview: View {
    @EnvironmentObject var model: AppModel
    @ObservedObject var state: IconPreviewState
    static let size = NSSize(width: 600, height: 150)

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let chosen = state.chosen {
                HStack(alignment: .firstTextBaseline, spacing: 4) {
                    Text(chosen.file).fontWeight(.semibold).lineLimit(1).truncationMode(.middle)
                    Text("· " + chosen.info).foregroundStyle(.secondary).lineLimit(1)
                }
                HStack(spacing: 10) {
                    tile(model.t("icon.preview.window"), Palette.card) {
                        HStack(spacing: 10) {
                            picture(chosen.image, 21)
                            Text("64%").font(.system(size: 20, weight: .semibold)).monospacedDigit()
                                .foregroundStyle(Tone.color("good"))
                        }
                    }
                    tile(model.t("icon.preview.menubar"), Palette.wall) {
                        HStack(spacing: 10) {
                            HStack(spacing: 3) {
                                Image(systemName: symbol(state.kind == "mouse" ? "headset" : "mouse"))
                                    .font(.system(size: 13))
                                Text("82")
                            }
                            HStack(spacing: 3) {
                                picture(chosen.image, 15)
                                Text("64")
                            }
                        }
                        .font(.system(size: 13, weight: .medium)).monospacedDigit()
                        .padding(.horizontal, 10)
                        .frame(height: 24)
                        .background(RoundedRectangle(cornerRadius: 6).fill(Palette.bar))
                    }
                    tile(model.t("icon.preview.reminder"), Palette.card) {
                        HStack(spacing: 10) {
                            picture(chosen.image, 20)
                                .frame(width: 38, height: 38)
                                .background(RoundedRectangle(cornerRadius: 9).fill(Color.primary.opacity(0.07)))
                            Capsule().fill(Color.primary.opacity(0.12)).frame(height: 4)
                                .overlay(alignment: .leading) {
                                    GeometryReader { box in
                                        Capsule().fill(Tone.color("warn")).frame(width: box.size.width * 0.18)
                                    }
                                }
                            Text("18%").font(.system(size: 18, weight: .semibold)).monospacedDigit()
                                .foregroundStyle(Tone.color("warn"))
                        }
                        .padding(.horizontal, 12)
                    }
                }
                .accessibilityElement(children: .combine)
            } else if let problem = state.problem {
                HStack(spacing: 12) {
                    Image(systemName: "exclamationmark.triangle")
                        .font(.system(size: 24))
                        .foregroundStyle(Tone.color("warn"))
                    VStack(alignment: .leading, spacing: 3) {
                        Text(problem.file).fontWeight(.semibold).lineLimit(1).truncationMode(.middle)
                        Text(problem.text).foregroundStyle(.secondary)
                    }
                }
                .padding(.horizontal, 8)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
                .accessibilityElement(children: .combine)
            } else {
                Text(model.t("icon.preview.empty"))
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 48)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .font(.system(size: 13))
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .frame(width: Self.size.width, height: Self.size.height, alignment: .topLeading)
    }

    /// The tiles' colors, as the approved design has them: a window's card, a wallpaper under a menu bar
    private enum Palette {
        static let card = dynamic(light: NSColor.white, dark: NSColor(white: 0.15, alpha: 1))
        static let wall = dynamic(light: NSColor(srgbRed: 0.616, green: 0.714, blue: 0.890, alpha: 1),
                                  dark: NSColor(srgbRed: 0.231, green: 0.247, blue: 0.388, alpha: 1))
        static let bar = dynamic(light: NSColor(white: 1, alpha: 0.55),
                                 dark: NSColor(srgbRed: 0.118, green: 0.118, blue: 0.125, alpha: 0.55))

        private static func dynamic(light: NSColor, dark: NSColor) -> Color {
            Color(nsColor: NSColor(name: nil) { appearance in
                appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? dark : light
            })
        }
    }

    private func picture(_ image: NSImage, _ size: CGFloat) -> some View {
        Image(nsImage: image).resizable().interpolation(.high).aspectRatio(contentMode: .fit)
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }

    private func tile<Content: View>(_ caption: String, _ fill: Color, @ViewBuilder _ content: () -> Content)
        -> some View {
        VStack(spacing: 5) {
            content()
                .frame(maxWidth: .infinity)
                .frame(height: 62)
                .background(RoundedRectangle(cornerRadius: 10).fill(fill))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.primary.opacity(0.1)))
            Text(caption).font(.system(size: 11)).foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity)
    }
}
