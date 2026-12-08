import QtQuick
import QtQuick.Window
import QtTest as Test

// Runs against the real entry points and a private PipeWire graph.
Item {
  id: root
  required property var panel
  required property var advanced
  property bool done: false
  property int phase: 0
  property int ticks: 0
  property var streamRow: null
  property var slider: null
  property var deviceRows: []
  property string sceneName: ""
  property int sceneCount: 0
  property var policy: null
  property int sliderMoves: 0
  property real lastMoved: -1
  property real lastReleased: -1

  Test.TestCase { id: pointer; name: "AudioPointer"; when: false; optional: true }
  Window {
    id: pointerWindow
    width: 320; height: 160; visible: false
    Flickable {
      id: pointerScroll
      anchors.fill: parent
      contentWidth: width
      contentHeight: 500
    }
  }
  Connections {
    target: root.slider
    function onMoved(value) { root.sliderMoves++; root.lastMoved = value }
    function onReleased(value) { root.lastReleased = value }
  }

  function check(condition, message) {
    if (condition) return true
    console.log("RUNTIME_FAILURE", message)
    Qt.quit()
    return false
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
  function managedRows() {
    return descendants(advanced).filter(function(item) {
      return item.deviceName !== undefined && item.aliasValue !== undefined
    })
  }
  function level(value) {
    return streamRow && Math.abs(panel.audioNodeVolume(streamRow.node) - value) < .01
  }
  function sliderX(fraction) {
    return Math.round(typeof root.slider.trackX === "function"
      ? root.slider.trackX(fraction)
      : root.slider.width * fraction)
  }
  Timer {
    interval: 50; repeat: true; running: !root.done
    onTriggered: {
      if (!root.check(++root.ticks < 300, "UI controls timed out at phase " + root.phase)) return
      if (root.panel.directDeviceMutationBusy || root.advanced.audioControlWritePending) return
      switch (root.phase) {
      case 0:
        if (!root.advanced.managedDevices.length || !root.advanced.profilesLoaded) return
        if (!root.check(root.advanced.audioCards.length === 1
            && root.advanced.audioCards[0].activeProfile === "HiFi"
            && root.advanced.audioPorts.length === 2, "native device catalog did not reach the panel")) return
        var restored = root.panel.candidateStreams.find(function(node) { return node.name === "audio_test_playback" })
        if (!restored || !root.panel.mutableAudioNode(restored)
            || Math.abs(root.panel.audioNodeVolume(restored) - 1) > .01) return
        if (!root.check(root.managedRows().length === 0, "unused routing tab created device rows")) return
        root.advanced.newOutputGroupName = "Unfinished group"
        root.advanced.selectTab(4)
        var advancedWindow = root.descendants(root.advanced).find(function(item) {
          return item.title === "Advanced Audio Control"
        })
        if (!root.check(!!advancedWindow, "Advanced window missing")) return
        advancedWindow.visible = true
        root.panel.open()
        if (!root.check(!root.advanced.opened && root.panel.opened,
            "Opening the mixer left the advanced window active")) return
        root.phase++
        break
      case 1:
        if (!root.panel.displayAudioStreams.length) return
        root.deviceRows = root.managedRows()
        if (!root.check(root.deviceRows.length === root.advanced.managedDevices.length, "routing tab did not populate")) return
        for (var tab = 0; tab < 6; tab++) root.advanced.selectTab(tab)
        root.advanced.selectTab(4)
        var returned = root.managedRows()
        if (!root.check(returned.length === root.deviceRows.length && returned.every(function(row) {
          return root.deviceRows.indexOf(row) !== -1
        }) && root.advanced.newOutputGroupName === "Unfinished group", "tab return recreated controls or lost draft")) return
        root.streamRow = root.descendants(root.panel).find(function(item) {
          return item.routeSection === "streams" && item.node && item.node.name === "audio_test_playback"
        })
        if (!root.check(!!root.streamRow, "playback row was not created")) return
        root.slider = root.descendants(root.streamRow).find(function(item) {
          return item.maximum !== undefined && typeof item.moved === "function"
        })
        if (!root.check(root.slider && root.slider.maximum === 1, "unboosted slider exceeds 100%")) return
        var originalStreams = root.panel.displayAudioStreams.slice()
        var transient = {id: 4000000, name: "test-transient", ready: true,
          isSink: true, isStream: true, audio: {volume: .4, muted: false, volumes: [.4, .4]},
          properties: {"object.id": "4000000", "object.serial": "4000000", "media.class": "Stream/Output/Audio"}}
        function samePlaybackRow() {
          return root.descendants(root.panel).find(function(item) {
            return item.routeSection === "streams" && item.node && item.node.name === "audio_test_playback"
          }) === root.streamRow
        }
        root.panel.displayAudioStreams = originalStreams.concat([transient])
        if (!root.check(samePlaybackRow(), "a new application recreated an existing mixer row")) return
        root.panel.displayAudioStreams = [transient].concat(originalStreams)
        if (!root.check(samePlaybackRow() && root.streamRow.rowIndex === 1,
            "reordering applications reset a mixer row or its navigation index")) return
        root.panel.displayAudioStreams = originalStreams
        if (!root.check(samePlaybackRow() && root.streamRow.rowIndex === 0,
            "closing another application recreated a mixer row")) return
        root.slider.moved(1.2)
        root.phase++
        break
      case 2:
        if (!root.level(1)) return
        root.panel.focusSection = "streams"
        root.panel.selectedIndex = root.streamRow.rowIndex
        root.panel.adjustVolume(.1)
        root.phase++
        break
      case 3:
        if (!root.check(root.level(1), "unboosted keyboard exceeds 100%")) return
        root.advanced.setOutputOverdrive(true)
        root.phase++
        break
      case 4:
        if (!root.panel.outputOverdrive) return
        if (!root.check(root.slider.maximum === 1.5, "boosted slider did not reach 150%")) return
        root.slider.moved(1.2)
        root.phase++
        break
      case 5:
        if (!root.level(1.2)) return
        root.panel.adjustVolume(.5)
        root.phase++
        break
      case 6:
        if (!root.level(1.5)) return
        root.advanced.setOutputOverdrive(false)
        root.phase++
        break
      case 7:
        if (root.panel.outputOverdrive || !root.level(1)) return
        if (!root.check(root.slider.maximum === 1, "disabled boost left the slider extended")) return
        if (root.advanced.sceneMutationBusy) return
        root.sceneName = root.advanced.nextSceneName()
        root.sceneCount = root.advanced.audioScenes.length
        root.advanced.saveCurrentScene()
        root.advanced.saveCurrentScene()
        if (!root.check(root.advanced.sceneMutationBusy, "scene capture did not block a duplicate save")) return
        root.phase++
        break
      case 8:
        if (root.advanced.sceneMutationBusy || root.advanced.audioScenes.length === root.sceneCount) return
        var scenes = root.advanced.audioScenes
        var savedIndex = scenes.findIndex(function(scene) { return scene.name === root.sceneName })
        if (!root.check(scenes.length === root.sceneCount + 1 && savedIndex >= 0
            && !root.advanced.sceneStatusIsError, "scene was not saved exactly once")) return
        if (!root.panel.audioScenes.some(function(scene) { return scene.name === root.sceneName })) return
        root.advanced.deleteSceneAt(savedIndex)
        root.advanced.deleteSceneAt(savedIndex)
        if (!root.check(root.advanced.sceneWritePending, "scene deletion did not guard its pending request")) return
        root.phase++
        break
      case 9:
        if (root.advanced.sceneMutationBusy || root.panel.audioScenes.length !== root.sceneCount) return
        if (!root.check(root.advanced.audioScenes.length === root.sceneCount
            && !root.advanced.sceneStatusIsError, "scene was not deleted from both panels")) return
        // Move the real control into a normal window: the headless compositor
        // does not support the quick panel's layer-shell pointer surface.
        root.slider.parent = pointerScroll.contentItem
        root.slider.x = 20
        root.slider.y = 30
        root.slider.width = 280
        pointerWindow.show()
        root.phase++
        break
      case 10:
        pointer.mousePress(root.slider, root.sliderX(.3), root.slider.height / 2)
        if (!root.check(root.slider.dragging, "pointer press did not start dragging")) return
        root.slider.enabled = false
        pointer.mouseRelease(root.slider, root.sliderX(.4), root.slider.height / 2)
        root.slider.enabled = true
        var moves = root.sliderMoves
        pointer.mouseMove(root.slider, root.sliderX(.7), root.slider.height / 2)
        if (!root.check(!root.slider.dragging && root.sliderMoves === moves,
            "canceled slider follows the mouse after release")) return
        pointer.mousePress(root.slider, root.sliderX(.2), root.slider.height / 2)
        pointer.mouseMove(root.slider, root.sliderX(.6), root.slider.height / 2)
        pointer.mouseRelease(root.slider, root.sliderX(.6), root.slider.height / 2)
        if (!root.check(!root.slider.dragging && Math.abs(root.lastReleased - root.lastMoved) < .001,
            "normal release lost the final slider value")) return
        var dragStart = root.sliderX(.3)
        var dragEnd = root.sliderX(.7)
        pointer.mouseDrag(root.slider, dragStart, root.slider.height / 2,
          dragEnd - dragStart, root.slider.height + 30)
        if (!root.check(!root.slider.dragging && Math.abs(root.lastMoved - .7) < .01
            && Math.abs(root.lastReleased - root.lastMoved) < .001
            && pointerScroll.contentY === 0, "slider drag outside the track lost its final value or scrolled the panel: "
            + JSON.stringify({dragging: root.slider.dragging, moved: root.lastMoved,
              released: root.lastReleased, contentY: pointerScroll.contentY}))) return
        moves = root.sliderMoves
        pointer.mouseMove(root.slider, root.sliderX(.4), root.slider.height / 2)
        if (!root.check(!root.slider.dragging && root.sliderMoves === moves,
            "slider resumed dragging after release outside the track")) return
        pointer.mousePress(root.slider, root.sliderX(.3), root.slider.height / 2)
        root.slider.visible = false
        pointer.mouseRelease(pointerWindow.contentItem, 300, 80)
        root.slider.visible = true
        moves = root.sliderMoves
        pointer.mouseMove(root.slider, root.sliderX(.8), root.slider.height / 2)
        if (!root.check(!root.slider.dragging && root.sliderMoves === moves,
            "hidden slider retained its drag after release outside the control")) return
        var touchStart = root.sliderX(.25)
        var touchMid = root.sliderX(.5)
        var touchEnd = root.sliderX(.75)
        var touchSeq = pointer.touchEvent(root.slider)
        touchSeq.press(0, root.slider, touchStart, root.slider.height / 2)
        touchSeq.commit()
        // Compositors refocus the pointer on touch-down, sending an unpressed
        // hover move while the touch drag is active; it must not cancel the drag.
        pointer.mouseMove(root.slider, touchMid, root.slider.height / 2)
        touchSeq.move(0, root.slider, touchEnd, root.slider.height / 2)
        touchSeq.commit()
        touchSeq.release(0, root.slider, touchEnd, root.slider.height / 2)
        touchSeq.commit()
        if (!root.check(!root.slider.dragging && Math.abs(root.lastMoved - .75) < .01
            && Math.abs(root.lastReleased - root.lastMoved) < .001
            && pointerScroll.contentY === 0, "touch drag did not update the slider: "
            + JSON.stringify({dragging: root.slider.dragging, moved: root.lastMoved,
              released: root.lastReleased, contentY: pointerScroll.contentY}))) return
        pointerWindow.hide()
        root.panel.close()
        if (!root.check(root.panel.displayAudioStreams.length > 0,
            "closing cleared mixer rows before the panel fade")) return
        root.advanced.selectTab(0)
        root.policy = root.descendants(root.advanced).find(function(item) {
          return item.coreDefinitions !== undefined && typeof item.setSetting === "function"
        })
        if (!root.check(root.policy && root.policy.loaded, "policy controller is unavailable")) return
        root.policy.setSetting("node.features.audio.mono", true)
        root.phase++
        break
      case 11:
        if (root.panel.displayAudioStreams.length > 0) return
        if (root.policy.busy || root.policy.settings["node.features.audio.mono"] !== true) return
        if (!root.check(!root.policy.error, "native policy write failed")) return
        root.policy.setSetting("device.routes.default-sink-volume", .5)
        root.phase++
        break
      case 12:
        if (root.policy.busy || Math.abs(root.policy.settings["device.routes.default-sink-volume"]-.5) > .001) return
        root.advanced.setBluetoothAutoSwitch(false)
        root.phase++
        break
      case 13:
        if (root.policy.busy || root.advanced.bluetoothAutoSwitch) return
        root.advanced.setBluetoothProfilePreference("latency")
        root.phase++
        break
      case 14:
        if (root.policy.busy || root.advanced.bluetoothProfilePreference !== "latency") return
        if (!root.check(!root.policy.error, "Bluetooth policy write failed")) return
        if (root.advanced.audioMutationBusy) return
        var port = root.advanced.audioPorts.find(function(p) { return p.direction === "output" })
        if (!root.check(port && port.identity, "port identity did not reach the control")) return
        root.advanced.setAudioPort(port, "[Out] Headphones")
        if (!root.check(root.advanced.portSetPending, "port request did not guard duplicate changes")) return
        root.phase++
        break
      case 15:
        if (root.advanced.audioMutationBusy) return
        if (!root.check(!root.advanced.portSetError, "native port selection failed")) return
        var output = root.advanced.audioPorts.find(function(p) { return p.direction === "output" })
        if (!output || output.activePort !== "[Out] Headphones") return
        root.advanced.setAudioPort(output, "[Out] Speaker")
        root.phase++
        break
      case 16:
        if (root.advanced.audioMutationBusy) return
        var original = root.advanced.audioPorts.find(function(p) { return p.direction === "output" })
        if (!original || original.activePort !== "[Out] Speaker") return
        if (!root.check(!root.advanced.portSetError, "original port was not restored")) return
        root.advanced.setAudioPort(original, "missing-port")
        root.phase++
        break
      case 17:
        if (root.advanced.audioMutationBusy) return
        if (!root.check(!!root.advanced.portSetError && !root.advanced.portSetPending,
            "rejected port selection left the control blocked or hid its error")) return
        root.advanced.setAudioProfile(root.advanced.audioCards[0], "headset")
        if (!root.check(root.advanced.profileSetPending, "profile request did not guard duplicate changes")) return
        root.phase++
        break
      case 18:
        if (root.advanced.audioMutationBusy) return
        if (!root.check(!root.advanced.profileSetError, "native profile selection failed")) return
        if (root.advanced.audioCards[0].activeProfile !== "headset") return
        root.advanced.setAudioProfile(root.advanced.audioCards[0], "HiFi")
        root.phase++
        break
      case 19:
        if (root.advanced.audioMutationBusy) return
        if (!root.check(!root.advanced.profileSetError, "original profile was not restored")) return
        if (root.advanced.audioCards[0].activeProfile !== "HiFi") return
        root.advanced.setAudioProfile(root.advanced.audioCards[0], "missing-profile")
        root.phase++
        break
      case 20:
        if (root.advanced.audioMutationBusy) return
        if (!root.check(!!root.advanced.profileSetError && !root.advanced.profileSetPending,
            "rejected profile selection left the control blocked or hid its error")) return
        var output = root.panel.candidateSinks.find(function(n) { return n.name === "audio_test_output" })
        var settings = root.descendants(root.panel).find(function(item) { return item.tooltipText === "Advanced audio" })
        root.panel.defaultSetPending = true
        var settingsEnabled = settings && settings.enabled
        root.panel.defaultSetPending = false
        if (!root.check(settingsEnabled, "audio navigation was disabled by a pending mutation")) return
        var departed = {id: 4000000, properties: {"object.serial": "4000000"}}
        if (!root.check(!!output && root.panel.setDefaultDevice(output, departed, "output"), "a stale previous default blocked selection")) return
        if (!root.check(root.panel.defaultSetPending && !root.panel.setDefaultSink(output), "default selection did not block duplicates")) return
        root.phase++
        break
      case 21:
        if (root.panel.defaultSetPending || root.panel.routeMutationBusy) return
        if (!root.check(!root.panel.defaultOutputError, "native default selection failed")) return
        var output = root.panel.candidateSinks.find(function(n) { return n.name === "audio_test_output" })
        var serial = root.panel.audioService.identityForNode(output).serial
        root.panel.setStreamRoute(root.panel.candidateStreams.find(function(n) { return n.name === "audio_test_playback" }), "override:"+serial, "playback")
        if (!root.check(root.panel.pendingStreamRoute !== null, "application route did not guard its pending request")) return
        root.phase++
        break
      case 22:
        if (root.panel.routeMutationBusy) return
        if (!root.check(!root.panel.streamRouteSetError && root.panel.streamRoute(root.panel.candidateStreams.find(function(n) { return n.name === "audio_test_playback" })).mode === "override", "native application pin did not reach the panel")) return
        var output = root.panel.candidateSinks.find(function(n) { return n.name === "audio_test_output" })
        root.panel.setStreamRoute(root.panel.candidateStreams.find(function(n) { return n.name === "audio_test_playback" }), "default:"+root.panel.audioService.identityForNode(output).serial, "playback")
        root.phase++
        break
      case 23:
        if (root.panel.routeMutationBusy) return
        if (!root.check(!root.panel.streamRouteSetError && root.panel.streamRoute(root.panel.candidateStreams.find(function(n) { return n.name === "audio_test_playback" })).mode === "default", "application default mode did not reach the panel")) return
        if (!root.check(root.panel.source
            && root.panel.source.name === "audio_test_null_input" && root.panel.hasInput
            && !root.panel.inputPeakSupported,
            "null input started an unsupported peak meter or lost controls: "
            + JSON.stringify({error: root.panel.defaultInputError,
              raw: root.panel.rawSource ? root.panel.rawSource.name : null,
              source: root.panel.source ? root.panel.source.name : null,
              hasInput: root.panel.hasInput, meter: root.panel.inputPeakSupported}))) return
        root.done = true
        console.log("RUNTIME_UI_SUCCESS volume, tabs, shared scenes, pointer drag, native policies, ports, profiles, defaults, application routes and null input")
      }
    }
  }
}
