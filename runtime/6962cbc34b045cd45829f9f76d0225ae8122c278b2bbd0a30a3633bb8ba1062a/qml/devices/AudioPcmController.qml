import QtQuick
import "../core/Model.js" as Model

Item {
  id: root

  property var service: null
  property bool active: false
  readonly property bool available: !!service && service.ready
    && (service.capabilities || []).indexOf("pcm.probe") !== -1
  readonly property var liveDevices: available ? service.pcmDevices || [] : []
  readonly property var devices: {
    var result = liveDevices.slice()
    var names = result.map(function(device) { return device.name })
    for (var name in saved) {
      if (Model.hasOwn(saved, name) && names.indexOf(name) < 0)
        result.push({name: name, label: name, identity: null})
    }
    return result
  }
  property var saved: ({})
  property var probed: ({})
  property bool loading: false
  property bool busy: false
  property string status: ""
  property bool statusIsError: false

  onActiveChanged: if (active) read()
  onAvailableChanged: {
    if (available) read()
    else {
      saved = ({})
      probed = ({})
      loading = false
      busy = false
    }
  }
  onLiveDevicesChanged: {
    var current = ({})
    for (var i = 0; i < liveDevices.length; i++) {
      var key = deviceKey(liveDevices[i])
      if (Model.hasOwn(probed, key)) current[key] = probed[key]
    }
    probed = current
  }

  function deviceKey(device) {
    var id = device.identity
    return id ? id.generation + ":" + id.id + ":" + id.serial : ""
  }
  function modeKey(mode) {
    return mode ? String(mode.rate) + ":" + mode.format : "auto"
  }
  function modeLabel(mode) {
    var formats = {S16LE: "16-bit", S24LE: "24-bit packed",
      S24_32LE: "24-bit in 32 bits", S32LE: "32-bit"}
    return (mode.rate / 1000) + " kHz · " + formats[mode.format]
  }
  function modeFor(device) {
    return Model.mapValue(saved, device.name, null)
  }
  function options(device) {
    var selected = modeFor(device)
    var values = [{value: "auto", label: "Auto"}]
    var modes = Model.mapValue(probed, deviceKey(device), [])
    for (var i = 0; i < modes.length; i++)
      values.push({value: modeKey(modes[i]), label: modeLabel(modes[i])})
    if (selected && !modes.some(function(m) { return modeKey(m) === modeKey(selected) }))
      values.push({value: modeKey(selected), label: modeLabel(selected)})
    if (device.identity)
      values.push({value: "probe", label: "Check supported formats", action: true})
    return values
  }
  function read() {
    if (!active || !available || loading) return
    loading = true
    service.request("pcm.read", {}, function(result, failure) {
      root.loading = false
      if (failure) {
        root.status = failure.message
        root.statusIsError = true
      } else {
        root.saved = result
      }
    })
  }
  function choose(device, key) {
    if (!available || busy || loading || service.transactionBusy) return
    status = ""
    statusIsError = false
    if (key === "probe" && device.identity) {
      busy = true
      service.request("pcm.probe", {identity: device.identity}, function(modes, failure) {
        root.busy = false
        root.statusIsError = !!failure
        if (failure) root.status = failure.message
        else {
          var next = Object.assign({}, root.probed)
          next[root.deviceKey(device)] = modes
          root.probed = next
          root.status = modes.length > 0 ? "Choose a supported PCM format"
            : "No supported PCM formats were found"
        }
      })
      return
    }
    var savedMode = modeFor(device)
    var mode = null
    if (key === "auto") {
      if (!savedMode) return
    } else {
      var choices = Model.mapValue(probed, deviceKey(device), [])
      mode = choices.find(function(choice) { return root.modeKey(choice) === key })
      if (!mode) return
    }
    busy = true
    status = "Restarting WirePlumber to apply the PCM setting"
    service.request("pcm.set", {name: device.name, identity: device.identity, mode: mode},
      function(result, failure) {
        root.busy = false
        root.statusIsError = !!failure || result.outcome !== "applied"
        root.status = failure ? failure.message : result.message || "PCM setting applied"
        root.read()
      }, {timeout: 30000})
  }
}
