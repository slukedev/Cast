import AppKit
import CastKit

@MainActor
public final class DockMenuBuilder: NSObject {
    private let controller: CastController

    public init(controller: CastController) {
        self.controller = controller
    }

    public func menu() -> NSMenu {
        let menu = NSMenu()
        if controller.phase.isActive {
            menu.addItem(item("Stop Casting", #selector(stop)))
            menu.addItem(.separator())
        }
        if controller.devices.isEmpty {
            let empty = NSMenuItem(title: "No Devices Found", action: nil, keyEquivalent: "")
            empty.isEnabled = false
            menu.addItem(empty)
        }
        for device in controller.devices {
            let entry = item(device.name, #selector(cast(_:)))
            entry.representedObject = device.id
            entry.state = controller.activeDevice?.id == device.id && controller.phase.isActive ? .on : .off
            menu.addItem(entry)
        }
        return menu
    }

    private func item(_ title: String, _ action: Selector) -> NSMenuItem {
        let entry = NSMenuItem(title: title, action: action, keyEquivalent: "")
        entry.target = self
        return entry
    }

    @objc private func stop() { controller.handle(.stop) }

    @objc private func cast(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? String else { return }
        controller.handle(.cast(deviceID: id))
    }
}
