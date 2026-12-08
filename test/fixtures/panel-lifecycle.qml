import QtQuick
import QtQuick.Window
import QtTest as Test
import Quickshell
import qs.Commons

ShellRoot {
  id: root
  property var service: null
  property bool mixerOpen: false
  property var advanced: null
  property var advancedWindow: null
  property var dropdown: null
  property var slider: null
  property var picker: null
  property var pickerList: null
  property var pickerScrollBar: null
  property string picked: ""
  property int wheelWrites: 0
  property real lastSliderValue: 0
  property int phase: 0
  property int hostCloses: 0
  property bool failed: false

  Test.TestCase { id: pointer; name: "MixerWheel"; when: false; optional: true }
  Window {
    id: wheelWindow
    width: 320
    height: 160
    Flickable {
      id: wheelScroll
      anchors.fill: parent
      contentWidth: width
      contentHeight: 500
    }
  }
  Connections {
    target: root.slider
    function onReleased(value) {
      root.wheelWrites++
      root.lastSliderValue = value
    }
  }
  Connections {
    target: root.picker
    function onChanged(value) { root.picked = value }
    function onSelectionChanged(values) { root.picker.values = values }
  }

  function check(condition, message) {
    if (condition) return true
    failed = true
    console.log("PANEL_LIFECYCLE_FAILURE", message)
    Qt.callLater(Qt.quit)
    return false
  }
  function create(path, properties) {
    var component = Qt.createComponent(ROOT_URL + path)
    if (!check(component.status === Component.Ready, component.errorString())) return null
    var item = component.createObject(root, properties)
    check(!!item, "Could not create " + path)
    return item
  }
  function highlightedOptions() {
    var highlighted = []
    for (var index = 0; index < pickerList.count; index++) {
      var option = pickerList.itemAtIndex(index)
      if (option && option.color.a > 0) highlighted.push(index)
    }
    return highlighted.join(",")
  }
  function descendants(item) {
    var found = [], pending = [item]
    while (pending.length) {
      var next = pending.pop()
      if (!next || found.indexOf(next) !== -1) continue
      found.push(next)
      var children = next.data || next.children || []
      for (var i = 0; i < children.length; i++) pending.push(children[i])
      if (next.contentItem) pending.push(next.contentItem)
    }
    return found
  }
  function checkCornerStyle(menu, search) {
    var outputGroup = create("qml/routing/AudioOutputGroupCreateRow.qml", {
      groupName: "", selectedMembers: [], options: [], busy: false
    })
    var device = create("qml/devices/AudioDevicePrefRow.qml", {
      deviceName: "test-device", title: "Test device", favorite: false, hidden: false,
      editingAlias: false, aliasValue: "", busy: false
    })
    if (!outputGroup || !device) return false
    var nameField = descendants(outputGroup).find(item => item.placeholderText === "Group name")
    var aliasField = descendants(device).find(item => item.placeholderText === "Custom name")
    var actionButton = descendants(device).find(item => item.tooltipText === "Rename device")
    if (!check(!descendants(advancedWindow).some(item => item.tooltipText === "Close"),
        "Advanced window should rely on the Omarchy titlebar instead of a duplicate close button")) return false
    if (!check(nameField && aliasField && actionButton, "Corner style test controls are missing")) return false
    var themed = [nameField.background, aliasField.background, actionButton,
      menu.parent, menu.background, search.background, pickerList.itemAtIndex(pickerList.currentIndex)]
    slider.meterEnabled = true
    slider.meterLevel = 0.6
    slider.meterHold = 0.8
    slider.tickCount = 3
    var sliderSurfaces = slider.children.filter(item => item.radius !== undefined)
    if (!check(sliderSurfaces.length > slider.tickCount, "Slider surfaces are missing")) return false
    var previousRadius = Style.cornerRadius
    for (var radius of [6, 9, 0]) {
      Style.cornerRadius = radius
      if (!check(themed.every(item => item && item.radius === radius),
          "A button, dropdown or field did not follow the Omarchy radius " + radius)) return false
      if (!check(sliderSurfaces.every(function(item) {
        if (radius === 0) return item.radius === 0
        if (item.width === slider.width) return item.radius === radius
        if (item.height === slider.trackHeight) return item.radius === slider.trackHeight / 2
        return item.radius === item.width / 2
      }), "An audio slider surface did not follow the Omarchy radius " + radius)) return false
    }
    Style.cornerRadius = previousRadius
    outputGroup.destroy()
    device.destroy()
    return true
  }
  QtObject {
    id: host
    property var bar: testBar
    function hide(id) { root.hostCloses++; root.advanced.close() }
  }
  QtObject {
    id: testBar
    function isBarWidgetOpen(id) { return root.mixerOpen }
    function summonBarWidget(id) {
      root.mixerOpen = true
      root.service.quickPanelOpened()
      return true
    }
    function hideBarWidget(id) { root.mixerOpen = false; return true }
  }
  Component.onCompleted: {
    // Exercise the shared service signal and the real advanced window/menu
    // without audio commands or a compositor for the mixer's layer surface.
    service = create("qml/core/Service.qml", { backendPreparationCommand: ["/bin/false"] })
    if (!service) return
    advanced = create("qml/panels/AdvancedAudio.qml", { service: service, shell: host })
    if (!advanced) return
    advancedWindow = descendants(advanced).find(function(item) {
      return item.title === "Advanced Audio Control"
    })
    if (!check(!!advancedWindow, "Advanced window missing")) return
    advanced.activeTab = 1
    dropdown = descendants(advanced).find(function(item) {
      return item.popupOpen !== undefined && typeof item.toggle === "function"
        && item.options && item.options.some(function(option) { return option.value === "quality" })
    })
    if (!check(!!dropdown, "Advanced preference menu missing")) return
  }
  Timer {
    interval: 100; running: !root.failed; repeat: true
    onTriggered: {
      if (root.phase === 0) {
        root.advanced.openRequested = true
        root.advancedWindow.visible = true
        root.dropdown.enabled = true
        root.dropdown.toggle()
      } else if (root.phase === 1) {
        if (!root.check(root.advanced.opened && root.dropdown.popupOpen,
            "Advanced window and menu did not open")) return
        // A stale proxy flag must not close the mixer that is replacing it.
        root.advanced.quickPanelProxyOpen = true
        testBar.summonBarWidget("ssupt.audio-control")
      } else if (root.phase === 2) {
        if (!root.check(root.mixerOpen && !root.advanced.opened
            && !root.dropdown.popupOpen && root.advanced.profileMenuCount === 0
            && root.hostCloses === 0, "Opening the mixer left an advanced window or menu active")) return
        root.mixerOpen = false
        root.advancedWindow.visible = true
        root.advanced.open("{}")
      } else if (root.phase === 3) {
        if (!root.check(root.mixerOpen && !root.advanced.opened && root.hostCloses === 0,
            "The advanced quick-panel proxy hid the new mixer")) return
        root.slider = root.create("qml/components/AudioSlider.qml", {
          parent: wheelScroll.contentItem, x: 20, y: 30, width: 280, value: 0.5
        })
        if (!root.slider) return
        wheelWindow.show()
      } else if (root.phase === 4) {
        pointer.mouseWheel(root.slider, root.slider.width / 2, root.slider.height / 2, 0, -120)
      } else if (root.phase === 5) {
        if (!root.check(wheelScroll.contentY > 0 && root.wheelWrites === 0,
            "The default wheel action did not scroll past the slider")) return
        wheelScroll.cancelFlick()
        wheelScroll.contentY = 0
        root.slider.wheelAdjustsSliders = true
        pointer.mouseWheel(root.slider, root.slider.width / 2, root.slider.height / 2, 0, -120)
      } else if (root.phase === 6) {
        if (!root.check(wheelScroll.contentY === 0 && root.wheelWrites === 1
            && Math.abs(root.lastSliderValue - 0.45) < 0.001,
            "Opting in did not send the wheel event to the slider")) return
        root.slider.wheelAdjustsSliders = false
        pointer.mouseClick(root.slider, root.slider.width / 2, root.slider.height / 2)
        if (!root.check(root.wheelWrites === 2, "Scroll-only mode blocked a pointer adjustment")) return
        wheelWindow.width = 420
        wheelWindow.height = 360
        var choices = Array.from({length: 16}, (_, index) => "Format " + index)
        choices.push({value: "pcm", label: "96 kHz · 24-bit packed"})
        root.picker = root.create("qml/components/AudioDropdown.qml", {
          parent: wheelWindow.contentItem, x: 310, y: 306, width: 100,
          value: "Format 13", options: choices
        })
        if (!root.picker) return
        root.picker.open()
      } else if (root.phase === 7) {
        var menu = pointer.findChild(root.picker, "audioDropdownPopup")
        if (!menu.opened) return
        var search = pointer.findChild(menu.contentItem, "audioDropdownSearch")
        root.pickerList = pointer.findChild(menu.contentItem, "audioDropdownOptions")
        root.pickerScrollBar = pointer.findChild(menu.contentItem, "audioDropdownScrollBar")
        var position = menu.contentItem.mapToItem(wheelWindow.contentItem, 0, 0)
        if (!root.check(root.picker.popupOpen && search.activeFocus
            && position.x >= 0 && position.y >= 0
            && position.x + menu.contentItem.width <= wheelWindow.width
            && position.y + menu.contentItem.height < root.picker.y,
            "The long dropdown did not fit above its trigger: " + JSON.stringify({
              open: root.picker.popupOpen, focused: search.activeFocus, x: position.x, y: position.y,
              width: menu.contentItem.width, height: menu.contentItem.height, trigger: root.picker.y
            }))) return
        if (!root.check(root.pickerList.currentIndex === 13 && root.pickerList.contentY > 0,
            "The dropdown did not reveal the current choice")) return
        if (!root.check(root.pickerScrollBar && root.pickerScrollBar.visible,
            "The overflowing dropdown did not show a scrollbar")) return
        if (!root.checkCornerStyle(menu, search)) return
        pointer.keyClick(Qt.Key_9)
        pointer.keyClick(Qt.Key_6)
      } else if (root.phase === 8) {
        if (!root.check(root.pickerList.count === 1, "Typing did not filter the options")) return
        if (!root.check(!root.pickerScrollBar.visible
            && root.pickerList.itemAtIndex(0).width === root.pickerList.width,
            "Filtering to one option left the scrollbar or its gutter visible")) return
        pointer.keyClick(Qt.Key_Down)
        pointer.keyClick(Qt.Key_Return)
      } else if (root.phase === 9) {
        if (!root.check(!root.picker.popupOpen && root.picked === "pcm",
            "Keyboard selection did not choose the matching option")) return
        root.picker.open()
      } else if (root.phase === 10) {
        if (!root.check(root.pickerList.count === 17, "The filter was retained after reopening")) return
        pointer.keyClick(Qt.Key_Escape)
        if (!root.check(!root.picker.popupOpen, "Escape did not dismiss the dropdown")) return
        root.picker.multiple = true
        root.picker.options = ["Speakers", "Headphones", "USB DAC"]
        root.picker.values = ["Speakers"]
        root.picker.open()
      } else if (root.phase === 11) {
        var shortMenu = pointer.findChild(root.picker, "audioDropdownPopup")
        if (!shortMenu.opened) return
        if (!root.check(!root.pickerScrollBar.visible,
            "A dropdown that exactly fits its options displayed a scrollbar")) return
        var middleOption = root.pickerList.itemAtIndex(1)
        pointer.mouseMove(middleOption, middleOption.width / 2, middleOption.height / 2)
        if (!root.check(root.highlightedOptions() === "1",
            "Hover should highlight just the row under the pointer")) return
        pointer.keyClick(Qt.Key_End)
        if (!root.check(root.highlightedOptions() === "2",
            "Keyboard navigation should highlight just the focused row")) return
        var firstOption = root.pickerList.itemAtIndex(0)
        pointer.mouseMove(firstOption, firstOption.width / 2, firstOption.height / 2)
        if (!root.check(root.highlightedOptions() === "0",
            "Moving the pointer should resume highlighting the hovered row")) return
        pointer.mouseMove(wheelWindow.contentItem, 8, 320)
        if (!root.check(root.highlightedOptions() === "",
            "Leaving the dropdown should clear the pointer highlight")) return
        var option = root.pickerList.itemAtIndex(1)
        pointer.mouseClick(option, option.width / 2, option.height / 2)
        if (!root.check(root.picker.popupOpen && root.picker.values.join(",") === "Speakers,Headphones",
            "The output group dropdown did not retain both choices")) return
        pointer.mouseClick(wheelWindow.contentItem, 8, 320)
        if (!root.check(!root.picker.popupOpen, "Clicking outside did not dismiss the dropdown")) return
        root.picked = ""
        root.picker.multiple = false
        root.picker.options = []
        root.picker.open()
      } else if (root.phase === 12) {
        var emptyMenu = pointer.findChild(root.picker, "audioDropdownPopup")
        if (!emptyMenu.opened) return
        pointer.keyClick(Qt.Key_Down)
        pointer.keyClick(Qt.Key_Home)
        pointer.keyClick(Qt.Key_Return)
        if (!root.check(root.picked === "",
            "Empty dropdown committed an undefined choice: " + root.picked)) return
        root.picker.close()
        console.log("PANEL_LIFECYCLE_SUCCESS")
        Qt.quit()
      }
      root.phase++
    }
  }
  Timer { interval: 5000; running: true; onTriggered: root.check(false, "Window lifecycle timed out") }
}
