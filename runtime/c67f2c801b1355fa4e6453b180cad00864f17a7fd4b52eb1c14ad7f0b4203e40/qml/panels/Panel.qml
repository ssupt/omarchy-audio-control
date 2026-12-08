import QtQuick
import QtQuick.Controls
import Quickshell
import Quickshell.Services.Mpris
import Quickshell.Services.Pipewire
import qs.Ui
import qs.Commons
import qs.Commons as Commons
import "../core/Model.js" as Model
import "../components"
import "../core"
import "../routing"
import "../scenes"

Panel {
  id: root
  moduleName: "omarchy.audio"
  ipcTarget: "omarchy.audio"

  AudioRuntime { id: runtime }

  property var service: null
  property var registeredAudioService: null
  readonly property var audioService: service ? service : bar && bar.shell
    ? bar.shell.serviceFor("ssupt.audio-control") : null
  readonly property bool activeMonitor: !!bar && bar.activeMonitor === true
  function toggleQuickMixer() {
    root.toggle()
    return true
  }
  function syncQuickPanelRegistration() {
    if (registeredAudioService && registeredAudioService !== audioService
        && typeof registeredAudioService.unregisterQuickPanel === "function")
      registeredAudioService.unregisterQuickPanel(root)
    registeredAudioService = audioService
    if (registeredAudioService && typeof registeredAudioService.registerQuickPanel === "function")
      registeredAudioService.registerQuickPanel(root)
  }
  onAudioServiceChanged: syncQuickPanelRegistration()
  Component.onCompleted: syncQuickPanelRegistration()
  Component.onDestruction: {
    if (registeredAudioService && typeof registeredAudioService.unregisterQuickPanel === "function")
      registeredAudioService.unregisterQuickPanel(root)
    registeredAudioService = null
  }
  Connections {
    target: root.audioService
    function onReadyChanged() {
      if (!root.audioService || !root.audioService.ready) {
        root.cachedAudioSinks = []
        root.cachedAudioSources = []
      }
    }
  }
  readonly property var nodes: Pipewire.nodes ? Pipewire.nodes.values : []
  readonly property var outputState: audioService && audioService.ready ? audioService.outputs : null
  readonly property var sink: Model.outputDefaultNode(nodes, Pipewire.defaultAudioSink, outputState)
  readonly property var rawSource: Pipewire.defaultAudioSource
  readonly property var inputLoopbacks: audioService && audioService.ready ? audioService.inputLoopbacks : null
  // PipeWire permits a sink monitor to be the default source. Treating that
  // loopback node as a microphone would expose the wrong mute/level controls
  // and produce misleading capture state in the panel.
  readonly property var source: usableInputNode(rawSource) && mutableAudioNode(rawSource)
    ? rawSource : null
  readonly property bool inputPeakSupported: Model.inputPeakSupported(source)
  AudioRulesController {
    service: root.audioService
    id: rulesStore
    nodes: root.nodes
    onWriteFinished: function(success) {
      if (success) return
      root.streamRouteSetError = "Application route changed, but its saved rule could not be updated"
    }
  }
  readonly property var mprisPlayers: Mpris.players ? Mpris.players.values : []
  readonly property var appLibrary: bar && bar.shell ? bar.shell.appLibrary : null
  readonly property var mediaService: bar && bar.shell
    ? bar.shell.firstPartyServiceFor("omarchy.media") : null
  readonly property var activeMediaPlayer: mediaService && mediaService.activePlayer
    ? mediaService.activePlayer : Model.pickActiveMprisPlayer(mprisPlayers, candidateStreams)
  readonly property var audioPreferences: audioService && audioService.stores.preferences ? audioService.stores.preferences : Model.parseAudioPreferences("")
  readonly property bool audioPreferencesLoaded: !!audioService && audioService.ready && !!audioService.stores.preferences
  readonly property bool outputOverdrive: !!audioService && !!audioService.stores.settings && audioService.stores.settings.outputOverdrive === true
  readonly property bool audioControlSettingsLoaded: !!audioService && audioService.ready && !!audioService.stores.settings
  onAudioControlSettingsLoadedChanged: if (audioControlSettingsLoaded) enforceOutputVolumeLimit()
  readonly property var audioScenes: audioService && audioService.stores.scenes ? audioService.stores.scenes.scenes : []
  readonly property bool audioScenesLoaded: !!audioService && audioService.ready && !!audioService.stores.scenes
  readonly property var audioRules: rulesStore.rules
  readonly property bool rulesLoaded: rulesStore.loaded
  property string sceneFeedback: ""
  property bool sceneFeedbackIsError: false
  property real inputPeakHold: 0
  property bool inputClipping: false
  readonly property real outputVolumeMaximum: outputOverdrive ? 1.5 : 1.0
  onOutputOverdriveChanged: enforceOutputVolumeLimit()

  readonly property var candidateSinks: rulesStore.sinks
  readonly property var candidateSources: rulesStore.sources
  readonly property var candidateStreams: rulesStore.playbackStreams
  onCandidateStreamsChanged: enforceOutputVolumeLimit()
  readonly property var candidateRecordingStreams: rulesStore.recordingStreams

  readonly property var sinkAvailability: audioService && audioService.ready
    ? audioService.outputs.availability || ({}) : ({})

  function usableInputNode(node) {
    return Model.usableInputNode(node, inputLoopbacks)
  }

  property var cachedAudioSinks: []
  property var cachedAudioSources: []

  // A combine sink can survive temporarily while one of its physical members
  // is disconnected. Keep the current default visible so the user can move
  // away from it, but never offer a degraded or unowned group as a new route.
  function outputSinkRouteAvailable(node) {
    var name = Model.nodeName(node)
    if (name === "" || !sinkAvailable(node)) return false
    if (!Model.isOutputGroupSink(name)) return true
    var group = rulesStore.groupForSink(name)
    return !!group && rulesStore.outputGroupAvailable(group)
  }

  readonly property var rawAudioSinks: {
    var list = []
    for (var i = 0; i < candidateSinks.length; i++) {
      var candidate = candidateSinks[i]
      var candidateName = Model.nodeName(candidate)
      if (candidateName !== "" && outputSinkRouteAvailable(candidate)
          && !deviceHidden(candidateName)) list.push(candidate)
    }
    var sinkName = Model.nodeName(sink)
    if (sinkName !== "" && !deviceHidden(sinkName) && list.indexOf(sink) < 0)
      list.unshift(sink)
    var sorted = list.slice()
    sorted.sort(Model.deviceSortComparator(audioRules.devices.favorites))
    return sorted
  }

  readonly property var rawAudioSources: {
    var list = []
    for (var i = 0; i < candidateSources.length; i++) {
      var candidate = candidateSources[i]
      var candidateName = Model.nodeName(candidate)
      if (candidateName !== "" && usableInputNode(candidate)
          && mutableAudioNode(candidate) && !deviceHidden(candidateName)) list.push(candidate)
    }
    var sourceName = Model.nodeName(source)
    if (sourceName !== "" && usableInputNode(source) && mutableAudioNode(source)
        && !deviceHidden(sourceName)
        && list.indexOf(source) < 0) list.unshift(source)
    var sorted = list.slice()
    sorted.sort(Model.deviceSortComparator(audioRules.devices.favorites))
    return sorted
  }

  readonly property var cachedVisibleAudioSinks: cachedAudioSinks.filter(function(node) {
    var name = Model.nodeName(node)
    return name !== "" && mutableAudioNode(node) && outputSinkRouteAvailable(node) && !deviceHidden(name)
  })
  readonly property var cachedVisibleAudioSources: cachedAudioSources.filter(function(node) {
    var name = Model.nodeName(node)
    return name !== "" && usableInputNode(node) && mutableAudioNode(node)
      && !deviceHidden(name)
  })
  readonly property var audioSinks: rawAudioSinks.length > 0
    ? rawAudioSinks : cachedVisibleAudioSinks
  readonly property var audioSources: rawAudioSources.length > 0
    ? rawAudioSources : cachedVisibleAudioSources
  readonly property var routingSinks: candidateSinks.filter(function(node) {
    return root.outputSinkRouteAvailable(node)
  })
  readonly property var routingSources: rulesStore.routeSources.filter(function(node) {
    return !root.deviceHidden(Model.nodeName(node))
  }).sort(Model.deviceSortComparator(audioRules.devices.favorites))
  readonly property string preferredOutputName: Model.preferredAudioNodeName(
    audioPreferences, "output", sink, audioSinks)
  readonly property string preferredInputName: Model.preferredAudioNodeName(
    audioPreferences, "input", source, audioSources)

  // Compact layout (advanced window setting): each device list collapses to
  // one picker row naming the current device until it is opened.
  readonly property bool compactDevices: !!audioService && !!audioService.stores
    && !!audioService.stores.settings && audioService.stores.settings.compactDevices === true
  readonly property bool wheelAdjustsSliders: !!audioService && !!audioService.stores
    && !!audioService.stores.settings && audioService.stores.settings.wheelAdjustsSliders === true
  property bool outputDevicesExpanded: false
  property bool inputDevicesExpanded: false
  readonly property bool outputDevicesExpandable: canExpandDeviceList(displayAudioSinks, sink)
  readonly property bool inputDevicesExpandable: canExpandDeviceList(displayAudioSources, source)
  readonly property bool outputDevicesCollapsed: compactDevices
    && (!outputDevicesExpanded || !outputDevicesExpandable)
    && displayAudioSinks.length > 0
  readonly property bool inputDevicesCollapsed: compactDevices
    && (!inputDevicesExpanded || !inputDevicesExpandable)
    && displayAudioSources.length > 0
  readonly property var activeOutputRowNode: activeDisplayNode(displayAudioSinks, sink, preferredOutputName)
  readonly property var activeInputRowNode: activeDisplayNode(displayAudioSources, source, preferredInputName)
  // Shared by every slider row so percentages line up down the panel.
  readonly property real percentColumnWidth: Style.space(36)
  onCompactDevicesChanged: {
    outputDevicesExpanded = false
    inputDevicesExpanded = false
    clampCursor()
  }
  onOutputDevicesExpandableChanged: {
    if (!outputDevicesExpandable) outputDevicesExpanded = false
    clampCursor()
  }
  onInputDevicesExpandableChanged: {
    if (!inputDevicesExpandable) inputDevicesExpanded = false
    clampCursor()
  }
  onOutputDevicesCollapsedChanged: clampCursor()
  onInputDevicesCollapsedChanged: clampCursor()

  function activeDisplayNode(list, liveDefault, preferredName) {
    if (liveDefault) {
      var liveName = Model.nodeName(liveDefault)
      for (var i = 0; i < list.length; i++) {
        if (list[i] === liveDefault || (liveName !== "" && Model.nodeName(list[i]) === liveName))
          return list[i]
      }
      return liveDefault
    }
    if (preferredName !== "") {
      for (var j = 0; j < list.length; j++)
        if (Model.nodeName(list[j]) === preferredName) return list[j]
    }
    return null
  }

  function canExpandDeviceList(list, liveDefault) {
    return list.length > 1 || (list.length === 1 && list[0] !== liveDefault
      && Model.nodeName(list[0]) !== Model.nodeName(liveDefault))
  }

  function toggleDeviceList(section) {
    var expanding = section === "output" ? !outputDevicesExpanded : !inputDevicesExpanded
    var list = section === "output" ? displayAudioSinks : displayAudioSources
    var expandable = section === "output" ? outputDevicesExpandable : inputDevicesExpandable
    if (expanding && !expandable) return false
    var active = section === "output" ? activeOutputRowNode : activeInputRowNode
    if (section === "output") outputDevicesExpanded = expanding
    else if (section === "input") inputDevicesExpanded = expanding
    else return false
    cursorActive = true
    focusSection = section
    // Opening lands on the current device so Enter alone keeps it.
    selectedIndex = expanding ? Math.max(0, list.indexOf(active)) : 0
    return true
  }

  readonly property var audioStreams: {
    var list = []
    for (var i = 0; i < candidateStreams.length; i++) {
      try {
        if (candidateStreams[i] && candidateStreams[i].audio) list.push(candidateStreams[i])
      } catch (_error) { }
    }
    return list
  }

  readonly property var recordingStreams: {
    var list = []
    for (var i = 0; i < candidateRecordingStreams.length; i++) {
      try {
        if (candidateRecordingStreams[i] && candidateRecordingStreams[i].audio)
          list.push(candidateRecordingStreams[i])
      } catch (_error) { }
    }
    return list
  }

  readonly property var activeRecordingLabels: Model.uniqueRecordingStreamLabels(
    Model.microphoneRecordingStreams(recordingStreams))
  readonly property int recordingApplicationCount: activeRecordingLabels.length
  readonly property real inputPeakLevel: {
    if (inputMuted) return 0
    var value = Number(inputPeakMonitor.peak)
    return isFinite(value) ? Math.max(0, Math.min(1, value)) : 0
  }
  readonly property color urgent: bar ? bar.urgent : Commons.Color.urgent
  readonly property string recordingTooltip: {
    var activeRecording = recordingApplicationCount > 0
    var canMuteMicrophone = activeRecording
      ? (masterState ? masterState.hasInput === true : hasInput)
      : hasInput
    var microphoneCurrentlyMuted = activeRecording ? activeRecordingMuted : inputMuted
    var microphoneAction = canMuteMicrophone
      ? "Middle-click to " + (microphoneCurrentlyMuted ? "unmute" : "mute") + " microphone"
      : ""
    if (!activeRecording) {
      var outputStatus = !hasOutput ? "Output unavailable"
        : outputMuted ? "Output muted" : "Output " + Math.round(outputVolume * 100) + "%"
      return microphoneAction === "" ? outputStatus : outputStatus + "\n" + microphoneAction
    }

    var access = recordingApplicationCount === 1
      ? "Microphone access · " + activeRecordingLabels[0]
      : "Microphone access by " + recordingApplicationCount + " apps\n"
        + activeRecordingLabels.join(", ")
    var state = activeRecordingMuted ? "Microphone muted"
      : (inputClipping ? "Microphone clipping" : "Microphone in use")
    return access + "\n" + state + (microphoneAction === "" ? "" : " · " + microphoneAction)
  }
  onInputPeakLevelChanged: {
    if (inputPeakLevel > inputPeakHold) {
      inputPeakHold = inputPeakLevel
      inputPeakHoldTimer.restart()
    }
    if (inputPeakLevel >= 0.98) {
      inputClipping = true
      inputClippingTimer.restart()
    }
  }
  onInputMutedChanged: if (inputMuted) {
    inputPeakHold = 0
    inputClipping = false
  }

  // Feed Repeaters with panel-local snapshots instead of the live PipeWire
  // model. PipeWire can remove nodes while Quickshell is dispatching the
  // removal signal; rebuilding a Repeater from that signal path has crashed
  // in Quickshell's PipeWire service. The snapshot timer lets that mutation
  // settle first, and closed panels keep their repeaters detached entirely.
  // Stable string keys preserve surviving delegates. Native PwNode objects
  // stay outside the item models so Qt never synthesizes delegate roles from
  // an object that can disappear during hardware removal.
  property var displayAudioSinks: []
  property var displayAudioSources: []
  property var displayAudioStreams: []
  property var displayRecordingStreams: []
  readonly property string nodeGeneration: audioService && audioService.snapshot.generation || ""
  AudioNodeModel { id: sinkRows; nodes: root.displayAudioSinks; generation: root.nodeGeneration }
  AudioNodeModel { id: sourceRows; nodes: root.displayAudioSources; generation: root.nodeGeneration }
  AudioNodeModel { id: streamRows; nodes: root.displayAudioStreams; generation: root.nodeGeneration }
  AudioNodeModel { id: recordingRows; nodes: root.displayRecordingStreams; generation: root.nodeGeneration }

  // The service publishes live links and explicit/default routing metadata.
  readonly property var streamRoutes: audioService && audioService.routes.playback || ({})
  readonly property var recordingStreamRoutes: audioService && audioService.routes.recording || ({})
  property int streamOutputMenuCount: 0
  readonly property bool streamOutputMenuOpen: streamOutputMenuCount > 0
  readonly property string streamRouteReadError: audioService && audioService.routes.error || ""
  property string streamRouteSetError: ""
  readonly property string streamRouteError: streamRouteSetError !== ""
    ? streamRouteSetError : streamRouteReadError
  property string defaultOutputError: ""
  property string defaultInputError: ""
  property string interactionError: ""
  readonly property string defaultDeviceError: defaultOutputError !== ""
    ? defaultOutputError : defaultInputError
  readonly property string panelError: !audioService || !audioService.ready
    ? "Audio service is unavailable" : audioService.error !== "" ? audioService.error
    : interactionError !== "" ? interactionError : defaultDeviceError !== ""
    ? defaultDeviceError : (streamRouteError !== "" ? streamRouteError : rulesStore.error)
  property var pendingStreamRoute: null
  property bool defaultSetPending: false
  property bool masterMutePending: false
  readonly property bool routeMutationBusy: !audioService || !audioService.ready || audioService.transactionBusy || defaultSetPending
    || masterMutePending || pendingStreamRoute !== null || rulesStore.busy
  readonly property bool directDeviceMutationBusy: !audioService || !audioService.ready || audioService.transactionBusy || sceneController.busy
    || defaultSetPending || masterMutePending
  onDirectDeviceMutationBusyChanged: if (!directDeviceMutationBusy)
    enforceOutputVolumeLimit()
  readonly property bool sceneMutationBusy: sceneController.busy || routeMutationBusy
    || streamOutputMenuOpen

  Timer {
    id: interactionErrorTimer
    interval: 6000
    onTriggered: root.interactionError = ""
  }

  function rejectAudioAction(message) {
    interactionError = message
    interactionErrorTimer.restart()
    return false
  }

  function clearInteractionError() {
    interactionErrorTimer.stop()
    interactionError = ""
  }


  // The default is ordered first and named by behavior. Applications on that
  // option follow later default changes; all other choices are persistent.
  readonly property var streamRouteSinks: displayAudioSinks.filter(function(node) {
    return root.outputSinkRouteAvailable(node)
  })
  readonly property var streamOutputOptions: Model.streamOutputOptions(
    streamRouteSinks, outputSinkRouteAvailable(sink) ? sink : null, routeNodeLabel)
  readonly property var recordingInputOptions: Model.recordingInputOptions(
    routingSources, source, nodeLabel)

  // A DSP sink -- a speaker tuning, or EasyEffects -- can be the selected output
  // without being where loudness lives: changing its volume alters the level going
  // *into* the processing, so the slider would move while the speakers did not,
  // and on a chain with a limiter it would change the tone as well.
  //
  // The shared native graph resolves the selected DSP output to its hardware.
  readonly property var volumeSink: Model.outputVolumeNode(nodes, sink, outputState)
  onVolumeSinkChanged: enforceOutputVolumeLimit()

  // Carry sub-notch touchpad deltas between wheel events.
  property real wheelAccumulator: 0

  readonly property real outputVolume: audioNodeVolume(volumeSink)
  readonly property bool outputMuted: audioNodeMuted(volumeSink)
  readonly property real inputVolume: audioNodeVolume(source)
  readonly property bool inputMuted: audioNodeMuted(source)

  // A deferred display snapshot can outlive its PipeWire object. Resolve the
  // object id back through the current graph before every direct mutation and
  // reject duplicate ids, replacements, and nodes that are not fully bound.
  function mutableAudioNode(node) {
    try {
      if (!node || node.ready !== true || !node.audio
          || nodes.length > 4096) return false
      var objectId = Model.nodeObjectId(node)
      if (objectId === "") return false
      var match = null
      for (var i = 0; i < nodes.length; i++) {
        var candidate = nodes[i]
        if (!candidate || Model.nodeObjectId(candidate) !== objectId) continue
        if (match) return false
        match = candidate
      }
      return match === node
    } catch (_error) {
      return false
    }
  }

  function audioNodeVolume(node) {
    if (!mutableAudioNode(node)) return 0
    try {
      var value = Number(node.audio.volume)
      return isFinite(value) ? value : 0
    } catch (_error) {
      return 0
    }
  }

  function audioNodeMuted(node) {
    if (!mutableAudioNode(node)) return false
    try { return node.audio.muted === true } catch (_error) { return false }
  }

  function setAudioNodeVolume(node, value, maximum) {
    var requested = Number(value)
    var ceiling = Number(maximum)
    if (!mutableAudioNode(node) || !isFinite(requested)
        || !isFinite(ceiling) || ceiling < 0) return false
    try {
      return !!audioService && audioService.changeNode(node, { volume: Math.max(0, Math.min(ceiling, requested)) })
    } catch (_error) {
      return false
    }
  }

  function setAudioNodeMuted(node, muted) {
    if (!mutableAudioNode(node)) return false
    try {
      return !!audioService && audioService.changeNode(node, { muted: muted === true })
    } catch (_error) {
      return false
    }
  }

  function toggleAudioNodeMute(node) {
    if (!mutableAudioNode(node)) return false
    try {
      return !!audioService && audioService.changeNode(node, { muted: node.audio.muted !== true })
    } catch (_error) {
      return false
    }
  }

  onRawAudioSinksChanged: if (rawAudioSinks.length > 0) cachedAudioSinks = rawAudioSinks
  onRawAudioSourcesChanged: if (rawAudioSources.length > 0) cachedAudioSources = rawAudioSources

  // Single cursor model shared by keyboard and mouse. Sections:
  //   "scenes"  — saved scene chips (apply on activation)
  //   "output"  — output slider + sink device list
  //   "input"   — input slider + source device list
  //   "streams"   — per-app playback streams
  //   "recording" — per-app recording streams
  // selectedIndex semantics within a section:
  //   -1            → on the slider row (h/l adjusts volume, m/Enter mute)
  //   0..N-1        → on the Nth device/stream row
  // Visuals derive from hasCursor/current via CursorSurface, never
  // from containsMouse — that's what keeps the highlight unique across
  // keyboard + mouse like wifi does.
  property string focusSection: "output"
  property int selectedIndex: -1
  property bool cursorActive: false
  property int headerIndex: 1

  // "header" is a virtual horizontal section for advanced settings + mute.
  readonly property bool settingsHeaderHasCursor: cursorActive && focusSection === "header" && headerIndex === 0
  readonly property bool powerHeaderHasCursor: cursorActive && focusSection === "header" && headerIndex === 1
  // Only channels that actually exist get a vote. When the backend snapshot is
  // ready, drive both the master switch and microphone indicator from the
  // confirmed PipeWire state across all active playback and recording targets.
  readonly property bool hasOutput: mutableAudioNode(volumeSink)
  readonly property bool hasInput: mutableAudioNode(source)
  readonly property var masterState: audioService && audioService.ready && audioService.snapshot && audioService.snapshot.master
    ? audioService.snapshot.master : null
  readonly property bool activeRecordingMuted: masterState
    ? masterState.recordingMuted === true
    : inputMuted
  readonly property bool anyAudible: masterState
    ? masterState.anyAudible === true
    : ((hasOutput && !outputMuted) || (hasInput && !inputMuted))
  readonly property string toggleHint: anyAudible ? "Mute" : "Unmute"

  readonly property color hoverFill: bar
    ? Style.hoverFillFor(bar.foreground, Commons.Color.accent)
    : "transparent"
  readonly property color selectedFill: bar
    ? Style.selectedFillFor(bar.foreground, Commons.Color.accent)
    : "transparent"

  function sectionCount(section) {
    if (section === "scenes") return audioScenes.length
    if (section === "output") return outputDevicesCollapsed
      ? (outputDevicesExpandable ? 1 : 0) : displayAudioSinks.length
    if (section === "input") return inputDevicesCollapsed
      ? (inputDevicesExpandable ? 1 : 0) : displayAudioSources.length
    if (section === "streams") return displayAudioStreams.length
    if (section === "recording") return displayRecordingStreams.length
    return 0
  }

  function sectionVisible(section) {
    if (section === "scenes") return audioScenes.length > 0
    if (section === "output") return true
    if (section === "input") return sectionCount("input") > 0 || hasInput
    if (section === "streams") return displayAudioStreams.length > 0
    if (section === "recording") return displayRecordingStreams.length > 0
    return false
  }

  function sectionHasSlider(section) {
    if (section === "output") return true
    if (section === "input") return hasInput
    return false  // stream rows carry their own sliders inline; not a section-level slider
  }

  // Order of visible sections, recomputed reactively so dropping a section
  // (e.g. no input devices) doesn't leave the cursor pointing at it.
  readonly property var visibleSections: {
    var list = []
    if (sectionVisible("scenes")) list.push("scenes")
    if (sectionVisible("output")) list.push("output")
    if (sectionVisible("input")) list.push("input")
    if (sectionVisible("streams")) list.push("streams")
    if (sectionVisible("recording")) list.push("recording")
    return list
  }

  function moveCursor(delta) {
    var sections = visibleSections
    if (sections.length === 0) return
    if (focusSection === "header") {
      if (delta > 0) { focusSection = sections[0]; selectedIndex = sectionHasSlider(sections[0]) ? -1 : 0 }
      return
    }
    var sIdx = sections.indexOf(focusSection)
    if (sIdx < 0) { focusSection = sections[0]; selectedIndex = sectionHasSlider(focusSection) ? -1 : 0; return }

    var idx = selectedIndex
    var max = sectionCount(focusSection) - 1  // last device index
    var hasSlider = sectionHasSlider(focusSection)
    var floor = hasSlider ? -1 : 0  // -1 = slider row

    if (delta > 0) {
      if (idx < max) { selectedIndex = idx + 1; return }
      // Fall through to next section.
      if (sIdx < sections.length - 1) {
        focusSection = sections[sIdx + 1]
        selectedIndex = sectionHasSlider(focusSection) ? -1 : 0
      }
    } else {
      if (idx > floor) { selectedIndex = idx - 1; return }
      // Escape upward.
      if (sIdx > 0) {
        focusSection = sections[sIdx - 1]
        var prevMax = sectionCount(focusSection) - 1
        selectedIndex = prevMax >= 0 ? prevMax : (sectionHasSlider(focusSection) ? -1 : 0)
      } else {
        focusSection = "header"
      }
    }
  }

  function setHeaderCursor(index) {
    cursorActive = true
    focusSection = "header"
    headerIndex = Math.max(0, Math.min(1, index))
    selectedIndex = -1
  }

  function adjustCursorHorizontal(delta) {
    if (focusSection === "header") {
      headerIndex = Math.max(0, Math.min(1, headerIndex + delta))
      return
    }
    adjustVolume(delta * 0.05)
  }

  function moveSection(delta) {
    var sections = visibleSections
    if (sections.length === 0) return
    var current = sections.indexOf(focusSection)
    if (current < 0) current = delta > 0 ? -1 : 0
    var next = (current + delta + sections.length) % sections.length
    focusSection = sections[next]
    selectedIndex = sectionHasSlider(focusSection) ? -1 : 0
    cursorActive = true
  }

  // Adjust the slider associated with the focused section. Output and
  // input sliders are real volume controls; on stream rows h/l adjusts
  // that stream's volume (so keyboard parity with the inline slider).
  // For device rows (selectedIndex >= 0 in output/input) h/l is a no-op
  // — the cursor is on a discrete row, not on the slider, and silently
  // moving the global slider would surprise the user.
  function adjustVolume(delta) {
    var node = null
    var maximum = outputVolumeMaximum
    if (focusSection === "output" && selectedIndex === -1) {
      node = volumeSink
    } else if (focusSection === "input" && selectedIndex === -1) {
      node = source
      maximum = 1
    } else if (focusSection === "streams" && selectedIndex >= 0 && selectedIndex < displayAudioStreams.length) {
      node = displayAudioStreams[selectedIndex]
    } else if (focusSection === "recording" && selectedIndex >= 0 && selectedIndex < displayRecordingStreams.length) {
      node = displayRecordingStreams[selectedIndex]
      maximum = 1.5
    } else {
      return
    }
    if (directDeviceMutationBusy)
      return rejectAudioAction("Audio is applying another change; retry in a moment")
    if (!setAudioNodeVolume(node, audioNodeVolume(node) + Number(delta), maximum))
      return rejectAudioAction("That device or application just changed; retry in a moment")
    clearInteractionError()
  }

  // Enter/Space: activate whatever the cursor is on.
  function activateCursor() {
    if (focusSection === "header") {
      if (headerIndex === 0) openAdvancedAudio()
      else toggleAllMuted()
      return
    }
    if (focusSection === "scenes") {
      applySceneAt(selectedIndex)
      return
    }
    if (focusSection === "output") {
      if (selectedIndex === -1) { toggleOutputMute(); return }
      if (outputDevicesCollapsed) { toggleDeviceList("output"); return }
      var sink = displayAudioSinks[selectedIndex]
      if (sink) {
        setDefaultSink(sink)
        if (compactDevices) { outputDevicesExpanded = false; selectedIndex = 0 }
      }
      return
    }
    if (focusSection === "input") {
      if (selectedIndex === -1) { toggleInputMute(); return }
      if (inputDevicesCollapsed) { toggleDeviceList("input"); return }
      var src = displayAudioSources[selectedIndex]
      if (src) {
        setDefaultSource(src)
        if (compactDevices) { inputDevicesExpanded = false; selectedIndex = 0 }
      }
      return
    }
    if (focusSection === "streams" && selectedIndex >= 0) {
      var row = streamRepeater.itemAt(selectedIndex)
      if (row && row.routeMenuAvailable) row.toggleOutputMenu()
      else {
        var st = displayAudioStreams[selectedIndex]
        if (!directDeviceMutationBusy) toggleAudioNodeMute(st)
      }
      return
    }
    if (focusSection === "recording" && selectedIndex >= 0) {
      var recordingRow = recordingStreamRepeater.itemAt(selectedIndex)
      if (recordingRow && recordingRow.routeMenuAvailable) recordingRow.toggleOutputMenu()
      else {
        var recordingStream = displayRecordingStreams[selectedIndex]
        if (!directDeviceMutationBusy) toggleAudioNodeMute(recordingStream)
      }
    }
  }

  function openAdvancedAudio() {
    controller.hide()
    if (bar && bar.shell && typeof bar.shell.summon === "function")
      bar.shell.summon("ssupt.audio-control", '{"view":"advanced"}')
    else
      Quickshell.execDetached([
        "omarchy-shell", "shell", "summon", "ssupt.audio-control", '{"view":"advanced"}'
      ])
  }

  function updateStreamOutputMenu(open) {
    streamOutputMenuCount = Math.max(0, streamOutputMenuCount + (open ? 1 : -1))
  }

  onOpenedChanged: {
    if (opened) {
      if (audioService && typeof audioService.quickPanelOpened === "function")
        audioService.quickPanelOpened()
      if (appLibrary && typeof appLibrary.refreshIcons === "function") appLibrary.refreshIcons()
      // Populate through the debounced refresh: assigning the display models
      // synchronously inside this signal regenerates every Repeater while
      // PipeWire nodes may still be churning from a device change, which has
      // crashed Quickshell during delegate incubation.
      scheduleDisplayAudioModelRefresh()
      focusSection = "output"
      headerIndex = 1
      selectedIndex = -1  // first keyboard cursor reveal starts on the output slider
      cursorActive = false
      Qt.callLater(resetScroll)
    } else {
      streamOutputMenuCount = 0
      outputDevicesExpanded = false
      inputDevicesExpanded = false
      audioModelRefreshTimer.stop()
    }
  }

  // Clamp / repair the cursor whenever any list refreshes underneath us.
  onAudioSinksChanged: {
    scheduleDisplayAudioModelRefresh()
  }
  onAudioSourcesChanged: {
    scheduleDisplayAudioModelRefresh()
  }
  onAudioStreamsChanged: {
    scheduleDisplayAudioModelRefresh()
  }
  onRecordingStreamsChanged: {
    scheduleDisplayAudioModelRefresh()
  }

  function listSnapshot(list) {
    return Model.listSnapshot(list)
  }

  // Refresh snapshots only when membership changes. Sliders and meters keep
  // observing the same native objects between changes.
  function serialSignature(list) {
    var parts = []
    for (var i = 0; i < list.length; i++) {
      var node = list[i]
      try {
        parts.push(node ? [
          Model.nodeSerial(node),
          Model.nodeObjectId(node),
          Model.nodeName(node),
          node.isSink === true,
          node.isStream === true
        ] : null)
      } catch (_error) {
        // Force a single model refresh when a cached native QObject vanished;
        // the next current-graph signature will then replace this sentinel.
        parts.push(["vanished", i])
      }
    }
    return JSON.stringify(parts)
  }

  function refreshDisplayAudioModels() {
    if (!opened) return
    var nextSinks = listSnapshot(audioSinks)
    var nextSources = listSnapshot(audioSources)
    var nextStreams = listSnapshot(audioStreams)
    var nextRecording = listSnapshot(recordingStreams)
    if (serialSignature(displayAudioSinks) !== serialSignature(nextSinks))
      displayAudioSinks = nextSinks
    if (serialSignature(displayAudioSources) !== serialSignature(nextSources))
      displayAudioSources = nextSources
    if (serialSignature(displayAudioStreams) !== serialSignature(nextStreams))
      displayAudioStreams = nextStreams
    if (serialSignature(displayRecordingStreams) !== serialSignature(nextRecording))
      displayRecordingStreams = nextRecording
    // A node may finish binding without changing the snapshot's object list.
    sinkRows.synchronize()
    sourceRows.synchronize()
    streamRows.synchronize()
    recordingRows.synchronize()
    clampCursor()
  }

  function scheduleDisplayAudioModelRefresh() {
    if (!opened) return
    audioModelRefreshTimer.restart()
  }

  function clearDisplayAudioModels() {
    audioModelRefreshTimer.stop()
    displayAudioSinks = []
    displayAudioSources = []
    displayAudioStreams = []
    displayRecordingStreams = []
    streamRouteSetError = ""
  }

  function streamSerial(node) {
    var group = Model.isRecordingStream(node) ? recordingStreams : audioStreams
    return Model.uniqueNodeSerial(group, node)
  }

  function streamRoute(node) {
    var serial = streamSerial(node)
    if (serial === "") return null
    if (pendingStreamRoute && pendingStreamRoute.stream === serial)
      return { target: pendingStreamRoute.target, mode: pendingStreamRoute.mode }
    var route = Model.mapValue(streamRoutes, serial, null)
    return route && typeof route === "object" ? route : null
  }

  function recordingStreamRoute(node) {
    var serial = streamSerial(node)
    if (serial === "") return null
    if (pendingStreamRoute && pendingStreamRoute.stream === serial)
      return { target: pendingStreamRoute.target, mode: pendingStreamRoute.mode }
    var route = Model.mapValue(recordingStreamRoutes, serial, null)
    return route && typeof route === "object" ? route : null
  }

  function setStreamRoute(node, optionValue, direction) {
    var streamSerialValue = streamSerial(node)
    var route = Model.parseStreamOutputOption(optionValue)
    if (streamSerialValue === "" || route.sink === "" || route.mode === "") {
      return rejectAudioAction("That application or device just changed; retry in a moment")
    }
    if (sceneController.busy || routeMutationBusy) {
      return rejectAudioAction("Audio is applying another change; retry in a moment")
    }

    var identity = audioService.identityForNode(node)
    var targets = direction === "recording" ? candidateSources : candidateSinks
    var target = null
    for (var i = 0; i < targets.length; i++) {
      if (Model.nodeSerial(targets[i]) === route.sink) {
        if (target) return rejectAudioAction("The audio destination is ambiguous; retry in a moment")
        target = targets[i]
      }
    }
    var targetIdentity = audioService.identityForNode(target)
    if (!identity || !targetIdentity)
      return rejectAudioAction("That application or device just changed; retry in a moment")
    clearInteractionError()
    streamRouteSetError = ""
    pendingStreamRoute = {
      direction: direction,
      stream: streamSerialValue,
      target: route.sink,
      mode: route.mode
    }
    audioService.request("route.set", { identity: identity, target: targetIdentity, mode: route.mode }, function(result, failure) {
      root.pendingStreamRoute = null
      root.streamRouteSetError = failure ? failure.message : result && result.outcome === "persistence_failed" ? result.message : ""
    }, { timeout: 45000 })
  }


  // Scroll the mixer back to the top when it reopens. Following the keyboard
  // cursor while it moves is handled separately by ensureCursorVisible.
  function resetScroll() {
    if (!scrollArea) return
    var flick = scrollArea.contentItem
    if (flick && flick.contentY !== undefined) flick.contentY = 0
  }

  function ensureCursorVisible(item) {
    if (!item || !scrollArea) return
    var flick = scrollArea.contentItem
    if (!flick || flick.contentY === undefined) return
    var margin = 6
    var maxY = Math.max(0, (flick.contentHeight || 0) - flick.height)
    if (maxY <= Style.space(24) || (root.focusSection === "output" && root.selectedIndex === -1)) {
      flick.contentY = 0
      return
    }
    var pt = item.mapToItem(flick.contentItem || flick, 0, 0)
    var top = pt.y
    var bottom = top + (item.height || 0)
    var viewTop = flick.contentY
    var viewBottom = viewTop + flick.height
    if (top < viewTop + margin) flick.contentY = Math.max(0, Math.min(maxY, top - margin))
    else if (bottom > viewBottom - margin)
      flick.contentY = Math.max(0, Math.min(maxY, bottom + margin - flick.height))
  }

  function clampCursor() {
    var sections = visibleSections
    if (!sections || !sections.length) return
    // "header" is virtual and never appears in visibleSections, so it has to
    // be let through: muting republishes the PipeWire snapshot, and clamping
    // would knock the cursor off the hero switch on every toggle.
    if (focusSection === "header") return
    if (sections.indexOf(focusSection) < 0) {
      focusSection = visibleSections[0]
      selectedIndex = sectionHasSlider(focusSection) ? -1 : 0
      return
    }
    var count = sectionCount(focusSection)
    var hasSlider = sectionHasSlider(focusSection)
    var floor = hasSlider ? -1 : 0
    if (selectedIndex > count - 1) selectedIndex = Math.max(floor, count - 1)
    if (selectedIndex < floor) selectedIndex = floor
  }

  function outputIcon(volume) {
    // Match the old Waybar pulseaudio glyph set. The Material Design speaker
    // icons render visually smaller in JetBrainsMono Nerd Font.
    if (!hasOutput) return ""
    if (isHeadphones(sink)) return "󰋋"
    if (outputMuted) return ""
    var v = volume === undefined ? outputVolume : volume
    if (v >= 0.67) return ""
    if (v >= 0.34) return ""
    if (v > 0) return ""
    return ""
  }

  function inputIcon() {
    if (!hasInput) return "󰍭"
    return inputMuted ? "󰍭" : "󰍬"
  }

  // Playful mood-name for a given output volume. Mirrors the brightness
  // panel's brightnessName ladder; bands are wide enough that small
  // tweaks don't rename the room you're in.
  function outputVolumeName(volume, muted) {
    return hasOutput ? Model.outputVolumeName(volume, muted) : "Output unavailable"
  }

  function setOutputVolume(v) {
    if (directDeviceMutationBusy || !mutableAudioNode(volumeSink)) return outputVolume
    var requested = Number(v)
    if (!isFinite(requested)) return outputVolume
    var volume = Math.max(0, Math.min(outputVolumeMaximum, requested))
    return setAudioNodeVolume(volumeSink, volume, outputVolumeMaximum) ? volume : outputVolume
  }

  function enforceOutputVolumeLimit() {
    if (!audioControlSettingsLoaded || (audioService && audioService.storeErrors && audioService.storeErrors.settings))
      return
    if (outputOverdrive || directDeviceMutationBusy) return
    if (outputVolume > 1) setOutputVolume(1)
    for (var i = 0; i < candidateStreams.length; i++) {
      var stream = candidateStreams[i]
      if (audioNodeVolume(stream) > 1) setAudioNodeVolume(stream, 1, 1)
    }
  }


  function showVolumeOsd(volume) {
    if (!bar || !bar.shell) return
    bar.shell.summon("omarchy.osd", JSON.stringify({
      icon: outputIcon(volume),
      value: Math.round(volume * 100)
    }))
  }

  function setInputVolume(v) {
    if (directDeviceMutationBusy || !mutableAudioNode(source)) return inputVolume
    var requested = Number(v)
    if (!isFinite(requested)) return inputVolume
    var volume = Math.max(0, Math.min(1, requested))
    return setAudioNodeVolume(source, volume, 1) ? volume : inputVolume
  }

  function toggleOutputMute() {
    if (directDeviceMutationBusy)
      return rejectAudioAction("Audio is applying another change; retry in a moment")
    if (!toggleAudioNodeMute(volumeSink))
      return rejectAudioAction("That output just changed; retry in a moment")
    clearInteractionError()
  }

  function toggleInputMute() {
    if (directDeviceMutationBusy)
      return rejectAudioAction("Audio is applying another change; retry in a moment")
    if (!toggleAudioNodeMute(source))
      return rejectAudioAction("That microphone just changed; retry in a moment")
    clearInteractionError()
  }

  function toggleBarInputMute() {
    if (recordingApplicationCount > 0 && masterState && masterState.hasInput === true) {
      if (directDeviceMutationBusy) {
        return rejectAudioAction("Audio is applying another change; retry in a moment")
      }
      if (!audioService || !audioService.ready || nodeGeneration === "") {
        return rejectAudioAction("Audio service is unavailable; retry in a moment")
      }
      var mute = !activeRecordingMuted
      clearInteractionError()
      masterMutePending = true
      audioService.request("audio.mute_all", {
        generation: nodeGeneration,
        muted: mute,
        scope: "inputs"
      }, function(_result, failure) {
        root.masterMutePending = false
        if (failure)
          root.rejectAudioAction(failure.message || "That microphone just changed; retry in a moment")
      }, { timeout: 15000 })
      return true
    }
    return toggleInputMute()
  }

  // The hero switch is the whole panel's on/off, covering active playback and
  // recording destinations including pinned streams. It reads as on while any
  // active destination is still audible.
  function toggleAllMuted() {
    if (directDeviceMutationBusy) {
      return rejectAudioAction("Audio is applying another change; retry in a moment")
    }
    if (!audioService || !audioService.ready || nodeGeneration === "") {
      return rejectAudioAction("Audio service is unavailable; retry in a moment")
    }
    var mute = anyAudible
    clearInteractionError()
    masterMutePending = true
    audioService.request("audio.mute_all", { generation: nodeGeneration, muted: mute }, function(_result, failure) {
      root.masterMutePending = false
      if (failure)
        root.rejectAudioAction(failure.message || "An audio device just changed; check its mute state and retry")
    }, { timeout: 15000 })
    return true
  }


  function setDefaultDevice(node, previous, direction) {
    if (!mutableAudioNode(node)) {
      return rejectAudioAction("That device just changed; wait a moment and retry")
    }
    if (sceneController.busy || routeMutationBusy) {
      return rejectAudioAction("Audio is applying another change; retry in a moment")
    }
    var identity = audioService.identityForNode(node)
    if (!identity) {
      return rejectAudioAction("Device snapshot is stale; wait a moment and retry")
    }
    // A previous default that already left the graph cannot be resolved here.
    // The backend recomputes it from routing state, so a stale previous must
    // never block the whole switch.
    var previousIdentity = previous ? audioService.identityForNode(previous) : null
    clearInteractionError()
    if (direction === "output") defaultOutputError = ""
    else defaultInputError = ""
    defaultSetPending = true
    audioService.request("default.set", { identity: identity, previous: previousIdentity }, function(result, failure) {
      root.defaultSetPending = false
      var message = failure ? failure.message : result && result.outcome === "persistence_failed" ? result.message : ""
      if (direction === "output") root.defaultOutputError = message
      else root.defaultInputError = message
    }, { timeout: 45000 })
    return true
  }

  function setDefaultSink(node) { return setDefaultDevice(node, sink, "output") }
  function setDefaultSource(node) { return setDefaultDevice(node, source, "input") }

  function sinkAvailable(node) {
    var name = Model.nodeName(node)
    if (name === "") return true
    return Model.mapValue(sinkAvailability, name, true) !== false
  }

  function friendlyDeviceLabel(text) {
    return Model.friendlyDeviceLabel(text)
  }

  function deviceAlias(name) {
    return rulesStore.aliasFor(name)
  }

  function deviceHidden(name) {
    return rulesStore.isHidden(name)
  }

  function nodeLabel(node) {
    var name = Model.nodeName(node)
    if (name !== "") {
      var alias = deviceAlias(name)
      if (alias !== "") return alias
    }
    return Model.nodeLabel(node)
  }

  function routeNodeLabel(node) {
    var label = nodeLabel(node)
    return Model.isOutputGroupSink(node) ? label + " · Output group" : label
  }

  function nodeProps(node) {
    return Model.nodeProps(node)
  }

  function isHeadphones(node) {
    return Model.isHeadphones(node)
  }

  function sinkGlyph(node) {
    return Model.sinkGlyph(node)
  }

  function sourceGlyph(node) {
    return Model.sourceGlyph(node)
  }

  function friendlyStreamLabel(label) {
    return Model.friendlyStreamLabel(label)
  }

  function streamLabelKey(label) {
    return Model.streamLabelKey(label)
  }

  function streamLabelIsGeneric(label) {
    return Model.streamLabelIsGeneric(label)
  }

  function rawStreamLabel(node) {
    return Model.rawStreamLabel(node)
  }

  function mprisPlayerLabel(player) {
    return Model.mprisPlayerLabel(player)
  }

  function mprisPlayerIsProxy(player) {
    return Model.mprisPlayerIsProxy(player)
  }

  function streamRepresentsMprisPlayer(streamLabel, playerLabel) {
    return Model.streamRepresentsMprisPlayer(streamLabel, playerLabel)
  }

  function mprisLabelsFor(predicate) {
    return Model.mprisLabelsFor(mprisPlayers, predicate)
  }

  function matchingMprisStreamLabel(label) {
    return Model.matchingMprisStreamLabel(label, mprisPlayers)
  }

  function unmatchedMprisStreamLabel(label) {
    // Spotify exposes its PipeWire stream as "audio-src". For generic stream
    // names, use the one MPRIS player not already represented by another audio
    // stream (e.g. Chromium, or ALSA apps like cliamp).
    return Model.unmatchedMprisStreamLabel(label, mprisPlayers, displayAudioStreams)
  }

  function streamLabel(node) {
    return Model.streamLabel(node, mprisPlayers, displayAudioStreams)
  }

  function recordingStreamLabel(node) {
    return Model.recordingStreamLabel(node)
  }

  function streamIconSource(node) {
    var name = Model.streamIconName(node, mprisPlayers, displayAudioStreams)
    if (!name) return ""
    var themed = Quickshell.iconPath(name, true)
    if (themed) return themed
    if (appLibrary && appLibrary.iconIndex
        && Model.mapValue(appLibrary.iconIndex, name, null)
        && typeof appLibrary.iconSource === "function") return appLibrary.iconSource(name)
    return ""
  }

  function streamRepresentsPlayer(node, player) {
    return Model.streamRepresentsPlayer(node, player, mprisPlayers, displayAudioStreams)
  }

  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  readonly property bool inputPeakActive: (root.opened || root.recordingApplicationCount > 0)
    && root.inputPeakSupported && !!root.source
  PwNodePeakMonitor {
    id: inputPeakMonitor
    node: root.inputPeakActive ? root.source : null
    enabled: root.inputPeakActive
  }

  AudioSceneController {
    id: sceneController
    service: root.audioService
    onApplyFinished: function(result) {
      var text = "Applied scene '" + result.name + "'"
      if (result.errors.length > 0)
        root.showSceneFeedback(text + ", but some steps failed", true)
      else if (result.skipped.length > 0)
        root.showSceneFeedback(text + " · skipped: " + result.skipped.join(", "), false)
      else
        root.showSceneFeedback(text, false)
    }
  }

  Timer {
    id: sceneFeedbackTimer
    interval: 6000
    onTriggered: root.sceneFeedback = ""
  }

  function showSceneFeedback(text, isError) {
    sceneFeedback = text
    sceneFeedbackIsError = isError
    sceneFeedbackTimer.restart()
  }

  function applySceneAt(index) {
    var scene = index >= 0 ? audioScenes[index] : null
    if (!scene) return
    if (sceneMutationBusy) {
      showSceneFeedback("Audio is applying another change; retry in a moment", true)
      return
    }
    clearInteractionError()
    sceneController.apply(scene)
  }

  Timer {
    id: audioModelRefreshTimer
    interval: 75
    repeat: false
    onTriggered: root.refreshDisplayAudioModels()
  }

  Timer {
    id: inputPeakHoldTimer
    interval: 1200
    repeat: false
    onTriggered: root.inputPeakHold = 0
  }

  Timer {
    id: inputClippingTimer
    interval: 2500
    repeat: false
    onTriggered: root.inputClipping = false
  }


  BarIconButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    tooltipText: root.recordingTooltip
    iconComponent: Component {
      Item {
        AudioBarIcon {
          anchors.fill: parent
          outputGlyph: root.outputIcon()
          recordingCount: root.recordingApplicationCount
          microphoneMuted: root.recordingApplicationCount > 0 ? root.activeRecordingMuted : root.inputMuted
          microphoneClipping: root.inputClipping
          foreground: root.barForeground
          urgent: root.urgent
          fontFamily: root.bar ? root.bar.fontFamily : Style.font.family
        }
      }
    }
    onPressed: function(b) {
      if (b === Qt.RightButton) root.toggleAllMuted()
      else if (b === Qt.MiddleButton) root.toggleBarInputMute()
      else root.toggle()
    }

    onWheelMoved: function(delta) {
      if (!root.hasOutput) return
      var wheel = Util.wheelSteps(root.wheelAccumulator, delta)
      root.wheelAccumulator = wheel.remainder
      if (wheel.steps === 0) return
      var volume = root.setOutputVolume(root.outputVolume + wheel.steps * 0.05)
      root.showVolumeOsd(volume)
    }
  }

  KeyboardPanel {
    id: panel
    anchorItem: button
    owner: root
    bar: root.bar
    open: root.opened
    // Keep the rows mounted for KeyboardPanel's 140 ms fade. Dropping the
    // models on logical close makes the card collapse before it disappears.
    onVisibleChanged: if (!visible) root.clearDisplayAudioModels()
    focusTarget: keyCatcher
    contentWidth: panel.fittedContentWidth(Style.space(380))
    contentHeight: panel.fittedContentHeight(panelColumn.implicitHeight, Style.space(560))

    PanelKeyCatcher {
      id: keyCatcher
      anchors.fill: parent
      blocked: root.streamOutputMenuOpen
      onMoveRequested: function(dx, dy) {
        if (!root.cursorActive) { root.cursorActive = true; return }
        if (dy !== 0) root.moveCursor(dy)
        else if (dx !== 0) root.adjustCursorHorizontal(dx)
      }
      onActivateRequested: if (root.cursorActive) root.activateCursor()
      onCloseRequested: {
        // In the compact layout Escape first folds an open device list.
        var outputOpen = root.outputDevicesExpanded && root.outputDevicesExpandable
        var inputOpen = root.inputDevicesExpanded && root.inputDevicesExpandable
        if (root.compactDevices && (outputOpen || inputOpen)) {
          var section = outputOpen && root.focusSection === "output" ? "output"
            : inputOpen && root.focusSection === "input" ? "input"
            : (outputOpen ? "output" : "input")
          root.toggleDeviceList(section)
          return
        }
        root.close()
      }
      onTabRequested: function(direction) { root.switchPanel(direction) }
      onTextKey: function(t) {
        // 'm' mutes whatever the cursor is on: focused section's slider
        // for output/input, or the focused playback/recording application.
        if (t === "m" || t === "M") {
          if (!root.cursorActive) return
          if ((root.focusSection === "streams" || root.focusSection === "recording")
              && root.selectedIndex >= 0) {
            var streams = root.focusSection === "recording"
              ? root.displayRecordingStreams : root.displayAudioStreams
            if (root.selectedIndex >= streams.length) return
            var s = streams[root.selectedIndex]
            if (!root.directDeviceMutationBusy) root.toggleAudioNodeMute(s)
          } else if (root.focusSection === "input") {
            root.toggleInputMute()
          } else if (root.focusSection !== "scenes") {
            root.toggleOutputMute()
          }
        }
      }

      ScrollView {
        id: scrollArea
        anchors.fill: parent
        clip: true
        ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
        ScrollBar.vertical: ScrollBar {
          id: panelScrollBar
          policy: panelColumn.implicitHeight > scrollArea.height
            ? ScrollBar.AsNeeded : ScrollBar.AlwaysOff
          interactive: false
          width: Style.space(5)
          background: Item { }
          contentItem: Rectangle {
            implicitWidth: Style.space(3)
            radius: 0
            color: root.bar.foreground
            opacity: panelScrollBar.active ? 0.55 : 0.25
          }
        }
        Binding {
          target: scrollArea.contentItem
          property: "interactive"
          value: panelColumn.implicitHeight > scrollArea.height
        }

        Column {
          id: panelColumn
          width: scrollArea.availableWidth
          spacing: Style.space(14)

          // ---------- Hero: speaker icon · title/status ----------
          Item {
            id: heroItem
            width: parent.width
            implicitHeight: Math.max(heroIcon.implicitHeight, heroLabels.implicitHeight, heroActions.implicitHeight)

            // Status only — the switch owns muting, mouse and keyboard alike.
            Text {
              textFormat: Text.PlainText
              id: heroIcon
              text: root.outputIcon()
              color: root.bar.foreground
              font.family: root.bar.fontFamily
              font.pixelSize: Style.font.display
              opacity: root.outputMuted ? 0.5 : 1.0
              anchors.left: parent.left
              anchors.verticalCenter: parent.verticalCenter
            }

            Row {
              id: heroActions
              anchors.right: parent.right
              anchors.verticalCenter: parent.verticalCenter
              spacing: Style.space(8)

              Button {
                id: settingsAction
                iconText: "󰒓"
                tooltipText: "Advanced audio"
                foreground: root.bar.foreground
                fontFamily: root.bar.fontFamily
                iconSize: Style.font.subtitle * 1.5
                horizontalPadding: Style.space(5)
                verticalPadding: Style.space(2)
                hasCursor: root.settingsHeaderHasCursor
                anchors.verticalCenter: parent.verticalCenter
                onHovered: function(on) { if (on) root.setHeaderCursor(0) }
                onClicked: root.openAdvancedAudio()
              }

              // Checked means something is still audible, so muting everything
              // reads as switching audio off.
              ToggleSwitch {
                id: powerSwitch
                checked: root.anyAudible
                hasCursor: root.powerHeaderHasCursor
                foreground: root.bar.foreground
                anchors.verticalCenter: parent.verticalCenter
                onHovered: function(on) { if (on) root.setHeaderCursor(1) }
                onToggled: root.toggleAllMuted()

                PanelToolTip {
                  visible: powerSwitch.containsMouse
                  text: root.toggleHint
                  fontFamily: root.bar.fontFamily
                }
              }
            }

            Column {
              id: heroLabels
              anchors.left: heroIcon.right
              anchors.leftMargin: Style.space(14)
              anchors.right: parent.right
              anchors.rightMargin: heroActions.width + Style.space(12)
              anchors.verticalCenter: parent.verticalCenter
              spacing: Style.space(2)

              Text {
                textFormat: Text.PlainText
                text: "Audio"
                color: root.bar.foreground
                font.family: root.bar.fontFamily
                font.pixelSize: Style.font.title
                font.bold: true
                elide: Text.ElideRight
                width: parent.width
              }

              Text {
                textFormat: Text.PlainText
                id: heroLabel
                text: root.outputVolumeName(
                  outputSlider.dragging ? outputSlider.liveValue : root.outputVolume,
                  root.outputMuted
                ).toUpperCase()
                color: Qt.darker(root.bar.foreground, 1.4)
                font.family: root.bar.fontFamily
                font.pixelSize: Style.font.caption
                font.bold: true
                font.letterSpacing: 1.2
                elide: Text.ElideRight
                width: parent.width
              }
            }
          }

          // ---- Scenes ----
          Column {
            width: parent.width
            spacing: Style.space(6)
            visible: root.audioScenes.length > 0

            PanelSectionHeader {
              text: "SCENES"
              foreground: root.bar.foreground
              fontFamily: root.bar.fontFamily
            }

            Flow {
              id: sceneChipFlow
              width: parent.width
              spacing: Style.space(4)

              Repeater {
                model: root.audioScenes

                CursorSurface {
                  id: sceneChip
                  required property var modelData
                  required property int index
                  readonly property string sceneName: modelData ? String(modelData.name || "") : ""
                  width: Math.min(sceneChipLabel.implicitWidth + Style.space(16), sceneChipFlow.width)
                  height: sceneChipLabel.implicitHeight + Style.space(10)
                  hasCursor: root.cursorActive && root.focusSection === "scenes"
                    && root.selectedIndex === sceneChip.index
                  onHasCursorChanged: if (hasCursor) root.ensureCursorVisible(sceneChip)
                  foreground: root.bar.foreground
                  fill: root.hoverFill
                  currentFill: root.selectedFill
                  bordered: true

                  Text {
                    textFormat: Text.PlainText
                    id: sceneChipLabel
                    anchors.centerIn: parent
                    text: sceneChip.sceneName
                    color: sceneChip.foreground
                    font.family: root.bar.fontFamily
                    font.pixelSize: Style.font.caption
                    font.bold: true
                    elide: Text.ElideRight
                    width: Math.min(implicitWidth, sceneChip.width - Style.space(12))
                  }

                  MouseArea {
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onContainsMouseChanged: if (containsMouse) {
                      root.cursorActive = true
                      root.focusSection = "scenes"
                      root.selectedIndex = sceneChip.index
                    }
                    onClicked: root.applySceneAt(sceneChip.index)
                  }
                }
              }
            }

            Text {
              textFormat: Text.PlainText
              visible: root.sceneFeedback !== ""
              width: parent.width
              text: root.sceneFeedback
              color: root.sceneFeedbackIsError
                ? root.urgent : Qt.darker(root.bar.foreground, 1.35)
              font.family: root.bar.fontFamily
              font.pixelSize: Style.font.caption
              wrapMode: Text.WordWrap
            }
          }

          // ---- Output devices ----
          PanelSeparator {
            foreground: root.bar.foreground
          }

          Column {
            width: parent.width
            spacing: Style.space(6)

            PanelSectionHeader {
              id: outputHeader
              text: "OUTPUT"
              foreground: root.bar.foreground
              fontFamily: root.bar.fontFamily
            }

            CursorSurface {
              id: outputSliderRow
              width: parent.width
              height: outputSlider.implicitHeight + Style.spacing.controlGap
              hasCursor: root.cursorActive && root.focusSection === "output" && root.selectedIndex === -1
              onHasCursorChanged: if (hasCursor) root.ensureCursorVisible(outputSliderRow)
              foreground: root.bar.foreground
              outline: true

              Text {
                textFormat: Text.PlainText
                id: outputPercent
                text: root.hasOutput
                  ? Math.round((outputSlider.dragging ? outputSlider.liveValue : root.outputVolume) * 100) + "%"
                  : "—"
                color: Qt.darker(root.bar.foreground, 1.4)
                font.family: root.bar.fontFamily
                font.pixelSize: Style.font.caption
                font.bold: true
                width: root.percentColumnWidth
                horizontalAlignment: Text.AlignRight
                anchors.right: parent.right
                anchors.rightMargin: Style.space(6)
                anchors.verticalCenter: parent.verticalCenter
                opacity: root.outputMuted ? 0.5 : 1.0
              }

              AudioSlider {
                id: outputSlider
                wheelAdjustsSliders: root.wheelAdjustsSliders
                bar: root.bar
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.left: parent.left
                anchors.right: outputPercent.left
                anchors.leftMargin: Style.space(6)
                anchors.rightMargin: Style.space(4)
                minimum: 0
                maximum: root.outputVolumeMaximum
                step: 0.05
                value: root.outputVolume
                opacity: root.outputMuted ? 0.5 : 1.0
                enabled: root.hasOutput && !root.directDeviceMutationBusy

                onMoved: function(v) { root.setOutputVolume(v) }
                onReleased: function(v) { root.setOutputVolume(v) }
                onRightClicked: root.toggleOutputMute()
              }

              HoverHandler {
                onHoveredChanged: if (hovered) {
                  root.cursorActive = true
                  root.focusSection = "output"
                  root.selectedIndex = -1
                }
              }
            }

            AudioDevicePickerRow {
              id: outputPicker
              visible: root.outputDevicesCollapsed
              width: panelColumn.width
              bar: root.bar
              section: "output"
              glyph: Model.sinkGlyph(root.activeOutputRowNode)
              label: root.activeOutputRowNode ? root.nodeLabel(root.activeOutputRowNode) : "No output"
              deviceCount: root.displayAudioSinks.length
              expandable: root.outputDevicesExpandable
              hasCursor: root.cursorActive && root.focusSection === "output"
                && root.selectedIndex === 0 && outputPicker.expandable
              onHasCursorChanged: if (hasCursor) root.ensureCursorVisible(outputPicker)
              foreground: root.bar.foreground
              fill: root.hoverFill
              onClaimed: function(section, index) {
                root.cursorActive = true
                root.focusSection = section
                root.selectedIndex = index
              }
              onActivated: root.toggleDeviceList("output")
            }

            Repeater {
              model: sinkRows

              AudioSinkRow {
                id: sinkDelegate
                required property int index
                required property string nodeKey
                visible: !root.outputDevicesCollapsed
                width: panelColumn.width
                node: sinkRows.nodeForKey(nodeKey)
                rowIndex: index
                bar: root.bar
                preferredName: root.preferredOutputName
                label: root.nodeLabel(sinkDelegate.node)
                outputGroup: Model.isOutputGroupSink(sinkDelegate.node)
                hasCursor: root.cursorActive && root.focusSection === "output"
                  && root.selectedIndex === sinkDelegate.rowIndex
                onHasCursorChanged: if (hasCursor) root.ensureCursorVisible(sinkDelegate)
                foreground: root.bar.foreground
                fill: root.hoverFill
                currentFill: root.selectedFill
                onClaimed: function(section, index) {
                  root.cursorActive = true
                  root.focusSection = section
                  root.selectedIndex = index
                }
                onActivated: function(node) {
                  root.setDefaultSink(node)
                  root.outputDevicesExpanded = false
                }
              }
            }
          }

          // ---- Input ----
          PanelSeparator {
            visible: root.displayAudioSources.length > 0 || root.hasInput
            foreground: root.bar.foreground
          }

          Column {
            width: parent.width
            spacing: Style.space(6)
            visible: root.displayAudioSources.length > 0 || root.hasInput

            Item {
              width: parent.width
              implicitHeight: Math.max(microphoneHeader.implicitHeight, microphoneClipping.implicitHeight)

              PanelSectionHeader {
                id: microphoneHeader
                text: "INPUT"
                foreground: root.bar.foreground
                fontFamily: root.bar.fontFamily
                anchors.left: parent.left
                anchors.verticalCenter: parent.verticalCenter
              }

              Text {
                textFormat: Text.PlainText
                id: microphoneClipping
                visible: root.inputClipping
                text: "CLIPPING"
                color: root.urgent
                font.family: root.bar.fontFamily
                font.pixelSize: Style.font.caption
                font.bold: true
                anchors.right: parent.right
                anchors.rightMargin: Style.space(6)
                anchors.verticalCenter: parent.verticalCenter
              }
            }

            CursorSurface {
              id: inputSliderRow
              visible: root.hasInput
              width: parent.width
              height: inputSlider.implicitHeight + Style.spacing.controlGap
              hasCursor: root.cursorActive && root.focusSection === "input" && root.selectedIndex === -1
              onHasCursorChanged: if (hasCursor) root.ensureCursorVisible(inputSliderRow)
              foreground: root.bar.foreground
              outline: true

              Text {
                textFormat: Text.PlainText
                id: microphonePercent
                text: Math.round((inputSlider.dragging ? inputSlider.liveValue : root.inputVolume) * 100) + "%"
                color: root.inputClipping ? root.urgent : Qt.darker(root.bar.foreground, 1.4)
                font.family: root.bar.fontFamily
                font.pixelSize: Style.font.caption
                font.bold: true
                width: root.percentColumnWidth
                horizontalAlignment: Text.AlignRight
                anchors.right: parent.right
                anchors.rightMargin: Style.space(6)
                anchors.verticalCenter: parent.verticalCenter
                opacity: root.inputMuted ? 0.5 : 1.0
              }

              // The meter shares the slider track: the solid bar is the live
              // microphone level, the dimmed fill and knob are the gain.
              AudioSlider {
                id: inputSlider
                wheelAdjustsSliders: root.wheelAdjustsSliders
                bar: root.bar
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.left: parent.left
                anchors.right: microphonePercent.left
                anchors.leftMargin: Style.space(6)
                anchors.rightMargin: Style.space(4)
                minimum: 0
                maximum: 1
                step: 0.05
                value: root.inputVolume
                opacity: root.inputMuted ? 0.5 : 1.0
                enabled: root.hasInput && !root.directDeviceMutationBusy
                meterEnabled: root.inputPeakSupported
                meterLevel: root.inputPeakLevel
                meterHold: root.inputPeakHold
                meterAlert: root.inputClipping
                meterAlertColor: root.urgent

                onMoved: function(v) { root.setInputVolume(v) }
                onReleased: function(v) { root.setInputVolume(v) }
                onRightClicked: root.toggleInputMute()
              }

              HoverHandler {
                onHoveredChanged: if (hovered) {
                  root.cursorActive = true
                  root.focusSection = "input"
                  root.selectedIndex = -1
                }
              }
            }

            AudioDevicePickerRow {
              id: inputPicker
              visible: root.inputDevicesCollapsed
              width: panelColumn.width
              bar: root.bar
              section: "input"
              glyph: Model.sourceGlyph(root.activeInputRowNode)
              label: root.activeInputRowNode ? root.nodeLabel(root.activeInputRowNode) : "No input"
              deviceCount: root.displayAudioSources.length
              expandable: root.inputDevicesExpandable
              hasCursor: root.cursorActive && root.focusSection === "input"
                && root.selectedIndex === 0 && inputPicker.expandable
              onHasCursorChanged: if (hasCursor) root.ensureCursorVisible(inputPicker)
              foreground: root.bar.foreground
              fill: root.hoverFill
              onClaimed: function(section, index) {
                root.cursorActive = true
                root.focusSection = section
                root.selectedIndex = index
              }
              onActivated: root.toggleDeviceList("input")
            }

            Repeater {
              model: sourceRows

              AudioSourceRow {
                id: sourceDelegate
                required property int index
                required property string nodeKey
                visible: !root.inputDevicesCollapsed
                width: panelColumn.width
                node: sourceRows.nodeForKey(nodeKey)
                rowIndex: index
                bar: root.bar
                preferredName: root.preferredInputName
                label: root.nodeLabel(sourceDelegate.node)
                hasCursor: root.cursorActive && root.focusSection === "input"
                  && root.selectedIndex === sourceDelegate.rowIndex
                onHasCursorChanged: if (hasCursor) root.ensureCursorVisible(sourceDelegate)
                foreground: root.bar.foreground
                fill: root.hoverFill
                currentFill: root.selectedFill
                onClaimed: function(section, index) {
                  root.cursorActive = true
                  root.focusSection = section
                  root.selectedIndex = index
                }
                onActivated: function(node) {
                  root.setDefaultSource(node)
                  root.inputDevicesExpanded = false
                }
              }
            }
          }

          // ---- Per-app playback and recording streams ----
          PanelSeparator {
            visible: root.displayAudioStreams.length > 0
            foreground: root.bar.foreground
          }

          Column {
            width: parent.width
            spacing: Style.space(10)
            visible: root.displayAudioStreams.length > 0

            PanelSectionHeader {
              text: "PLAYBACK"
              foreground: root.bar.foreground
              fontFamily: root.bar.fontFamily
            }

            Repeater {
              id: streamRepeater
              model: streamRows

              AudioStreamRow {
                id: streamDelegate
                wheelAdjustsSliders: root.wheelAdjustsSliders
                required property int index
                required property string nodeKey
                width: panelColumn.width
                node: streamRows.nodeForKey(nodeKey)
                volumeMaximum: root.outputVolumeMaximum
                nodeLive: root.mutableAudioNode(streamDelegate.node)
                rowIndex: index
                recording: false
                bar: root.bar
                monitorEnabled: root.opened
                representsPlayer: root.streamRepresentsPlayer(streamDelegate.node, root.activeMediaPlayer)
                currentRoute: streamDelegate.recording
                  ? root.recordingStreamRoute(streamDelegate.node)
                  : root.streamRoute(streamDelegate.node)
                routeOptions: streamDelegate.recording
                  ? root.recordingInputOptions : root.streamOutputOptions
                streamLabel: streamDelegate.recording
                  ? root.recordingStreamLabel(streamDelegate.node)
                  : root.streamLabel(streamDelegate.node)
                iconSource: root.streamIconSource(streamDelegate.node)
                routeAvailable: root.streamSerial(streamDelegate.node) !== ""
                routeSetBusy: root.routeMutationBusy
                mutationBlocked: root.directDeviceMutationBusy
                hasCursor: root.cursorActive
                  && root.focusSection === (streamDelegate.recording ? "recording" : "streams")
                  && root.selectedIndex === streamDelegate.rowIndex
                onHasCursorChanged: if (hasCursor) root.ensureCursorVisible(streamDelegate)
                foreground: root.bar.foreground
                fill: root.hoverFill
                onClaimed: function(section, index) {
                  root.cursorActive = true
                  root.focusSection = section
                  root.selectedIndex = index
                }
                onVolumeRequested: function(value) {
                  if (!root.directDeviceMutationBusy)
                    root.setAudioNodeVolume(streamDelegate.node, value, streamDelegate.volumeMaximum)
                }
                onMuteRequested: {
                  if (!root.directDeviceMutationBusy)
                    root.toggleAudioNodeMute(streamDelegate.node)
                }
                onRouteChosen: function(route) {
                  root.setStreamRoute(streamDelegate.node, route,
                    streamDelegate.recording ? "recording" : "playback")
                }
                onPopupToggled: function(open) {
                  root.updateStreamOutputMenu(open)
                  if (!open && root.opened) Qt.callLater(function() { if (root.opened) keyCatcher.forceActiveFocus() })
                }
              }
            }
          }

          PanelSeparator {
            visible: root.displayRecordingStreams.length > 0
            foreground: root.bar.foreground
          }

          Column {
            width: parent.width
            spacing: Style.space(10)
            visible: root.displayRecordingStreams.length > 0

            PanelSectionHeader {
              text: "RECORDING"
              foreground: root.bar.foreground
              fontFamily: root.bar.fontFamily
            }

            Repeater {
              id: recordingStreamRepeater
              model: recordingRows

              AudioStreamRow {
                id: recordingStreamDelegate
                wheelAdjustsSliders: root.wheelAdjustsSliders
                required property int index
                required property string nodeKey
                width: panelColumn.width
                node: recordingRows.nodeForKey(nodeKey)
                nodeLive: root.mutableAudioNode(recordingStreamDelegate.node)
                rowIndex: index
                recording: true
                volumeMaximum: 1.5
                bar: root.bar
                monitorEnabled: root.opened
                representsPlayer: root.streamRepresentsPlayer(recordingStreamDelegate.node, root.activeMediaPlayer)
                currentRoute: recordingStreamDelegate.recording
                  ? root.recordingStreamRoute(recordingStreamDelegate.node)
                  : root.streamRoute(recordingStreamDelegate.node)
                routeOptions: recordingStreamDelegate.recording
                  ? root.recordingInputOptions : root.streamOutputOptions
                streamLabel: recordingStreamDelegate.recording
                  ? root.recordingStreamLabel(recordingStreamDelegate.node)
                  : root.streamLabel(recordingStreamDelegate.node)
                iconSource: root.streamIconSource(recordingStreamDelegate.node)
                routeAvailable: root.streamSerial(recordingStreamDelegate.node) !== ""
                routeSetBusy: root.routeMutationBusy
                mutationBlocked: root.directDeviceMutationBusy
                hasCursor: root.cursorActive
                  && root.focusSection === (recordingStreamDelegate.recording ? "recording" : "streams")
                  && root.selectedIndex === recordingStreamDelegate.rowIndex
                onHasCursorChanged: if (hasCursor) root.ensureCursorVisible(recordingStreamDelegate)
                foreground: root.bar.foreground
                fill: root.hoverFill
                onClaimed: function(section, index) {
                  root.cursorActive = true
                  root.focusSection = section
                  root.selectedIndex = index
                }
                onVolumeRequested: function(value) {
                  if (!root.directDeviceMutationBusy)
                    root.setAudioNodeVolume(recordingStreamDelegate.node, value, recordingStreamDelegate.volumeMaximum)
                }
                onMuteRequested: {
                  if (!root.directDeviceMutationBusy)
                    root.toggleAudioNodeMute(recordingStreamDelegate.node)
                }
                onRouteChosen: function(route) {
                  root.setStreamRoute(recordingStreamDelegate.node, route,
                    recordingStreamDelegate.recording ? "recording" : "playback")
                }
                onPopupToggled: function(open) {
                  root.updateStreamOutputMenu(open)
                  if (!open && root.opened) Qt.callLater(function() { if (root.opened) keyCatcher.forceActiveFocus() })
                }
              }
            }
          }

          Text {
            textFormat: Text.PlainText
            visible: root.panelError !== ""
            width: parent.width
            text: root.panelError
            color: root.bar.urgent
            font.family: root.bar.fontFamily
            font.pixelSize: Style.font.bodySmall
            wrapMode: Text.WordWrap
          }
        }
      }
    }
  }

}
