import QtQuick
import Quickshell
import Quickshell.Io
import Quickshell.Services.Pipewire
import "AudioProtocol.js" as Protocol
import "Model.js" as Model
import "ReleasePaths.js" as ReleasePaths

// Exactly one shell-owned client. The two UI surfaces share immutable state
// and submit commands through this boundary; the backend owns transactions.
Item {
  id: root
  property var shell: null
  property var manifest: null
  property string omarchyPath: ""
  // Tests can inject a backend. Normal launches prepare a matching native
  // executable before starting the protocol's five-second hello deadline.
  property var backendCommand: []
  property var backendPreparationCommand: [decodeURIComponent(Qt.resolvedUrl(ReleasePaths.root + "scripts/audio-service").toString().replace(/^file:\/\//, "")), "--prepare"]
  readonly property bool connected: backend.running
  property bool ready: false
  property string backendVersion: ""
  property var capabilities: []
  property string error: ""
  property var state: ({})
  property var stores: ({})
  property var storeErrors: ({})
  property var policies: ({})
  property var profiles: []
  property var ports: []
  property var outputs: ({})
  property var inputLoopbacks: ({})
  property var recordingRouteLoopbacks: ({})
  property var pcmDevices: []
  property var routes: ({ playback: {}, recording: {}, error: "" })
  readonly property bool busy: state.busy === true
  readonly property bool transactionBusy: busy
    && state.operation !== "node.audio" && state.operation !== "node.level"
  onTransactionBusyChanged: if (!transactionBusy) flushNodeChanges()
  property var client: null
  property bool destroying: false
  property bool faulted: false
  property string lastLevelError: ""
  property string preparedPathOutput: ""
  property var inFlightNodeChanges: ({})
  property var pendingNodeChanges: ({})
  property int activeTransactions: 0
  property int nodeChangeEpoch: 0

  // The quick mixer and advanced window share one audio control session.
  signal quickPanelOpened()

  // Capture events belong to the shared service, not each monitor's panel.
  readonly property bool captureNotifications: !stores.settings || stores.settings.captureNotifications !== false
  property bool notificationsAvailable: false
  property var observedRecordingLabels: []
  property bool recordingObservationReady: false
  readonly property var candidateRecordingStreams: Model.classifyAudioNodes(
    Pipewire.nodes ? Pipewire.nodes.values : []).recordingStreams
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
  onActiveRecordingLabelsChanged: {
    if (recordingObservationReady) recordingChangeTimer.restart()
    else observedRecordingLabels = Model.listSnapshot(activeRecordingLabels)
  }

  function observeRecordingApplications() {
    var current = Model.listSnapshot(activeRecordingLabels)
    var additions = Model.addedRecordingStreamLabels(observedRecordingLabels, current)
    observedRecordingLabels = current
    if (!captureNotifications || additions.length === 0 || !notificationsAvailable) return

    function escapeMarkup(text) {
      return String(text || "")
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
    }
    var safe = []
    for (var i = 0; i < additions.length; i++) safe.push(escapeMarkup(additions[i]))
    var summary = "Microphone access started"
    var body = safe.length === 1
      ? safe[0] + " is now using the microphone."
      : safe.length + " applications started using the microphone: " + safe.join(", ")
    Quickshell.execDetached([
      "notify-send",
      "--app-name", "Advanced Audio Control",
      "--icon", "audio-input-microphone-symbolic",
      "--urgency", "normal",
      "--expire-time", "8000",
      "--",
      summary,
      body
    ])
  }

  function isNonLevelMutation(method, settings) {
    if (settings && settings.mutating === false) return false
    return ["hello", "health", "state.subscribe", "store.read",
      "diagnostics.refresh", "diagnostics.copy", "node.audio", "node.level"].indexOf(method) === -1
  }
  function request(method, params, callback, settings) {
    if (!client) {
      if (callback) callback(null, Protocol.failure("not_ready", "Audio service is starting", false))
      return ""
    }
    var transactional = isNonLevelMutation(method, settings)
    var wrapped = callback
    var savedPending = null
    var savedEpoch = nodeChangeEpoch || 0
    if (transactional) {
      // Save queued tails and epoch until client.request confirms dispatch;
      // if rejected synchronously (not ready / queue full / invalid), restore them intact.
      savedPending = pendingNodeChanges
      if (client.hasCapacity()) {
        pendingNodeChanges = ({})
        nodeChangeEpoch = savedEpoch + 1
      }
      activeTransactions = (activeTransactions || 0) + 1
      wrapped = function(result, failure) {
        root.activeTransactions = Math.max(0, (root.activeTransactions || 0) - 1)
        try { if (callback) callback(result, failure) }
        finally { root.flushNodeChanges() }
      }
    }
    var id = client.request(method, params || {}, wrapped, settings)
    if (transactional && id === "" && savedPending !== null) {
      pendingNodeChanges = savedPending
      nodeChangeEpoch = savedEpoch
    }
    return id
  }
  function identityForNode(node) {
    if (!ready || !state.graphReady || !node) return null
    var id = Model.nodeObjectId(node)
    var serial = Model.nodeSerial(node)
    var nodes = state.nodes || []
    var found = false
    for (var i = 0; i < nodes.length; i++) {
      if (String(nodes[i].id) === id && nodes[i].serial === serial) { found = true; break }
    }
    return found ? { generation: state.generation, id: Number(id), serial: serial } : null
  }
  function clearNodeChanges() {
    inFlightNodeChanges = ({})
    pendingNodeChanges = ({})
    activeTransactions = 0
    nodeChangeEpoch = (nodeChangeEpoch || 0) + 1
  }
  function patchesEqual(a, b) {
    if (!a || !b) return false
    var keysA = Object.keys(a)
    var keysB = Object.keys(b)
    if (keysA.length !== keysB.length) return false
    for (var i = 0; i < keysA.length; i++) {
      var key = keysA[i]
      if (!Model.hasOwn(b, key) || a[key] !== b[key]) return false
    }
    return true
  }
  function flushNodeChanges() {
    if (!client || !client.hasCapacity() || transactionBusy || (activeTransactions || 0) > 0) return
    var generation = String(state && state.generation || "")
    var keys = Object.keys(pendingNodeChanges)
    for (var i = 0; i < keys.length; i++) {
      var key = keys[i]
      var entry = pendingNodeChanges[key]
      if (!entry || (generation !== "" && entry.identity.generation !== generation)) {
        delete pendingNodeChanges[key]
        continue
      }
      if (Model.hasOwn(inFlightNodeChanges, key)) continue
      if (!client.hasCapacity()) break
      delete pendingNodeChanges[key]
      inFlightNodeChanges[key] = {
        identity: entry.identity,
        patch: entry.patch,
        retryOnBusy: false,
        epoch: nodeChangeEpoch || 0
      }
      var params = { identity: entry.identity }
      for (var field in entry.patch)
        if (Model.hasOwn(entry.patch, field)) params[field] = entry.patch[field]
      ;(function(nodeKey) {
        request("node.level", params, function(_result, failure) {
          var inflight = root.inFlightNodeChanges[nodeKey]
          delete root.inFlightNodeChanges[nodeKey]
          if (failure && failure.code === "busy" && inflight && inflight.retryOnBusy
              && inflight.epoch === (root.nodeChangeEpoch || 0)
              && !Model.hasOwn(root.pendingNodeChanges, nodeKey)) {
            // Re-queue a suppressed matching release after a retryable busy conflict,
            // unless a newer transactional mutation (e.g. scene.apply) invalidated it.
            root.pendingNodeChanges[nodeKey] = { identity: inflight.identity, patch: inflight.patch }
          }
          // A route change can briefly reject a level request while its device
          // parameters settle. The slider already reads back the observed value;
          // this retryable conflict is not a panel error.
          if (failure && failure.code !== "busy") {
            root.lastLevelError = failure.message
            root.error = failure.message
          } else if (!failure && root.lastLevelError && root.error === root.lastLevelError) {
            root.lastLevelError = ""
            root.error = ""
          }
          root.flushNodeChanges()
        })
      })(key)
    }
  }
  function changeNode(node, patch) {
    var identity = identityForNode(node)
    if (!identity || !patch || typeof patch !== "object") return false
    var key = identity.generation + ":" + identity.id + ":" + identity.serial
    var clean = ({})
    for (var field in patch)
      if (Model.hasOwn(patch, field)) clean[field] = patch[field]
    if (Object.keys(clean).length === 0) return false
    if (!Model.hasOwn(pendingNodeChanges, key)
        && Model.hasOwn(inFlightNodeChanges, key)
        && inFlightNodeChanges[key].epoch === (nodeChangeEpoch || 0)
        && patchesEqual(inFlightNodeChanges[key].patch, clean)) {
      inFlightNodeChanges[key].retryOnBusy = true
      return true
    }
    var merged = ({})
    if (Model.hasOwn(pendingNodeChanges, key)) {
      var previous = pendingNodeChanges[key].patch
      for (var prevKey in previous)
        if (Model.hasOwn(previous, prevKey)) merged[prevKey] = previous[prevKey]
    }
    for (var nextKey in clean)
      if (Model.hasOwn(clean, nextKey)) merged[nextKey] = clean[nextKey]
    pendingNodeChanges[key] = { identity: identity, patch: merged }
    flushNodeChanges()
    return true
  }
  function scheduleReconnect() {
    if (destroying) return
    // Defer process changes out of its signal handler to avoid binding loops.
    reconnectTimer.restart()
  }
  Component.onCompleted: {
    client = new Protocol.Client({
      expectedBuildId: ReleasePaths.buildId,
      deadline: function(value) {
        deadlineTimer.stop()
        if (value && !root.destroying) {
          deadlineTimer.interval = Math.max(1, value - Date.now())
          deadlineTimer.start()
        }
      },
      write: function(frame) { backend.write(frame) },
      ready: function(value, info) {
        root.ready = value
        root.backendVersion = info ? String(info.version || "") : ""
        root.capabilities = info ? info.capabilities : []
        if (value) {
          root.faulted = false
          root.lastLevelError = ""
          root.error = ""
        } else {
          root.clearNodeChanges()
        }
      },
      capacity: function() { root.flushNodeChanges() },
      state: function(value) {
        if (JSON.stringify(root.stores) !== JSON.stringify(value.stores || {})) root.stores = value.stores || {}
        if (JSON.stringify(root.storeErrors) !== JSON.stringify(value.storeErrors || {})) root.storeErrors = value.storeErrors || {}
        if (JSON.stringify(root.policies) !== JSON.stringify(value.policies || {})) root.policies = value.policies || {}
        if (JSON.stringify(root.profiles) !== JSON.stringify(value.profiles || [])) root.profiles = value.profiles || []
        if (JSON.stringify(root.ports) !== JSON.stringify(value.ports || [])) root.ports = value.ports || []
        if (JSON.stringify(root.routes) !== JSON.stringify(value.routes || {})) root.routes = value.routes || {}
        if (JSON.stringify(root.outputs) !== JSON.stringify(value.outputs || {})) root.outputs = value.outputs || {}
        if (JSON.stringify(root.inputLoopbacks) !== JSON.stringify(value.inputLoopbacks || {}))
          root.inputLoopbacks = value.inputLoopbacks || {}
        if (JSON.stringify(root.recordingRouteLoopbacks) !== JSON.stringify(value.recordingRouteLoopbacks || {}))
          root.recordingRouteLoopbacks = value.recordingRouteLoopbacks || {}
        if (JSON.stringify(root.pcmDevices) !== JSON.stringify(value.pcmDevices || []))
          root.pcmDevices = value.pcmDevices || []
        root.state = value
      },
      fault: function(message) {
        root.faulted = true
        root.lastLevelError = ""
        root.error = message
        if (!root.destroying) restartProcessTimer.restart()
      },
      callbackError: function() { console.warn("Audio command callback failed") }
    })
    if (backendCommand.length) launchTimer.start()
    else {
      root.error = "Preparing audio service…"
      root.preparedPathOutput = ""
      prepareBackend.running = true
    }
  }
  Component.onDestruction: {
    destroying = true
    reconnectTimer.stop()
    restartProcessTimer.stop()
    launchTimer.stop()
    deadlineTimer.stop()
    recordingChangeTimer.stop()
    backend.running = false
    prepareBackend.running = false
    if (client) client.reset(Protocol.failure("disconnected", "Audio plugin closed", false))
  }
  PwObjectTracker { objects: root.candidateRecordingStreams }

  // Capture notifications are best-effort; probe once so a missing
  // notify-send never turns into repeated spawn failures.
  Process {
    id: notificationProbeProc
    running: true
    command: ["/bin/sh", "-c", "command -v notify-send >/dev/null 2>&1"]
    onExited: function(exitCode) { root.notificationsAvailable = exitCode === 0 }
  }

  Timer {
    interval: 1500
    running: !root.recordingObservationReady
    repeat: false
    onTriggered: {
      root.observedRecordingLabels = Model.listSnapshot(root.activeRecordingLabels)
      root.recordingObservationReady = true
    }
  }

  Timer {
    id: recordingChangeTimer
    interval: 150
    repeat: false
    onTriggered: root.observeRecordingApplications()
  }

  Process {
    id: prepareBackend
    command: root.backendPreparationCommand
    stdout: SplitParser {
      splitMarker: ""
      onRead: function(chunk) {
        if (root.preparedPathOutput.length < 4096)
          root.preparedPathOutput += String(chunk).slice(0, 4096 - root.preparedPathOutput.length)
      }
    }
    stderr: SplitParser {
      splitMarker: "\n"
      onRead: function(line) {
        console.warn("Audio preparation:", String(line).slice(0, 1024))
        if (String(line).indexOf("Audio backend preparation failed:") === 0)
          root.error = String(line).slice(0, 1024)
      }
    }
    onExited: function(code, _status) {
      if (root.destroying) return
      var path = root.preparedPathOutput.trim()
      if (code === 0 && path.charAt(0) === "/" && path.indexOf("\n") === -1) {
        root.backendCommand = [path, "--plugin"]
        root.error = ""
        launchTimer.start()
      } else {
        if (root.error === "Preparing audio service…")
          root.error = "Audio service preparation failed; see the plugin README for native build requirements"
        root.scheduleReconnect()
      }
    }
  }
  Process {
    id: backend
    command: root.backendCommand
    stdinEnabled: true
    stdout: SplitParser {
      splitMarker: ""
      onRead: function(chunk) { if (root.client) root.client.feed(chunk) }
    }
    // Forward diagnostics without accumulating an unbounded stderr document.
    stderr: SplitParser {
      splitMarker: ""
      onRead: function(chunk) { console.warn("Audio backend:", String(chunk).slice(0, 1024)) }
    }
    onStarted: {
      root.faulted = false
      if (root.client) root.client.open()
    }
    onExited: function(_code, _status) {
      if (root.destroying) return
      var wasFaulted = root.faulted
      root.faulted = false
      if (!wasFaulted)
        root.error = "Audio service is unavailable; check that the plugin release includes its backend"
      if (root.client) root.client.reset(Protocol.failure("disconnected", root.error, false))
      root.scheduleReconnect()
    }
    onRunningChanged: if (!running && !root.destroying) root.scheduleReconnect()
  }
  Timer {
    id: launchTimer
    interval: 1
    onTriggered: if (!root.destroying) backend.running = true
  }
  Timer {
    id: restartProcessTimer
    interval: 1
    onTriggered: {
      if (root.destroying) return
      backend.running = false
      root.scheduleReconnect()
    }
  }
  Timer {
    id: deadlineTimer
    onTriggered: if (root.client) root.client.tick()
  }
  Timer {
    interval: 15000
    repeat: true
    running: root.ready
    onTriggered: root.request("health", {}, null, { mutating: false, timeout: 5000 })
  }
  Timer {
    id: reconnectTimer
    interval: 5000
    onTriggered: {
      if (root.destroying) return
      if (root.backendCommand.length) {
        if (!backend.running) backend.running = true
      } else if (!prepareBackend.running) {
        root.preparedPathOutput = ""
        prepareBackend.running = true
      }
    }
  }
}
