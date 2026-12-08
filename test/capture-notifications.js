const assert = require('node:assert/strict')
const fs = require('node:fs')
const vm = require('node:vm')
const Model = require('../qml/core/Model.js')

const panel = fs.readFileSync(require.resolve('../qml/panels/Panel.qml'), 'utf8')
const service = fs.readFileSync(require.resolve('../qml/core/Service.qml'), 'utf8')
const notifications = []

// Execute the real QML observer for the shell's one service and three panels.
function observer(source) {
  const body = source.match(/  function observeRecordingApplications\(\) \{([\s\S]*?)\n  \}/)
  if (!body) return null
  const context = vm.createContext({
    Model, Quickshell: { execDetached: command => notifications.push(command) },
    activeRecordingLabels: [], observedRecordingLabels: [],
    captureNotifications: true, notificationsAvailable: true,
    listSnapshot: Model.listSnapshot
  })
  context.observe = vm.runInContext('(function() {' + body[1] + '\n})', context)
  return context
}

const observers = [observer(service), ...Array.from({ length: 3 }, () => observer(panel))].filter(Boolean)
function update(labels) {
  for (const owner of observers) {
    owner.activeRecordingLabels = labels
    owner.observe()
  }
}

// Startup captures form a silent baseline, as in the QML warmup timer.
for (const owner of observers) owner.observedRecordingLabels = ['Already running']
update(['Already running'])
assert.equal(notifications.length, 0, 'Startup captures must stay silent')
update([])

update(['Firefox'])
assert.equal(notifications.length, 1, 'One capture must send once across three monitors')
assert.equal(notifications[0].at(-3), '--', 'notify-send must terminate options before positional arguments')
assert.equal(notifications[0].at(-1), 'Firefox is now using the microphone.')
update(['--app-name=<script>&"evil"'])
assert.equal(notifications.length, 2)
assert.equal(notifications[1].at(-3), '--')
assert.equal(notifications[1].at(-1), '--app-name=&lt;script&gt;&amp;"evil" is now using the microphone.')
update(['Firefox'])
assert.equal(notifications.length, 3, 'Returning after replacing capture must notify')
update(['Firefox'])
assert.equal(notifications.length, 3, 'An unchanged capture must stay silent')
update(['Firefox', 'Discord'])
assert.equal(notifications.length, 4, 'A different app must notify without a cooldown')
update([])
update(['Firefox'])
assert.equal(notifications.length, 5, 'A stopped app may notify again immediately')

for (const owner of observers) owner.captureNotifications = false
update(['Firefox', 'Zoom'])
assert.equal(notifications.length, 5, 'The preference must disable notifications')
for (const owner of observers) owner.captureNotifications = true
update(['Firefox', 'Zoom'])
assert.equal(notifications.length, 5, 'Re-enabling must not replay existing captures')
for (const owner of observers) owner.notificationsAvailable = false
update(['Firefox', 'Zoom', 'Discord'])
assert.equal(notifications.length, 5, 'A missing notify-send must stay silent')

for (const owner of observers) owner.notificationsAvailable = true
update([])
const monitors = [
  { 'stream.monitor': 'true' }, { 'stream.monitor': '1' }, { 'media.category': 'Monitor' },
  { 'stream.capture.sink': 'true' }, { 'stream.capture.sink': '1' }
].map((properties, index) => ({
  name: `Desktop meter ${index}`, isStream: true, isSink: false, ready: true, audio: {}, properties
}))
const microphone = {
  name: 'Microphone app', isStream: true, isSink: false, ready: true, audio: {},
  properties: { 'application.name': 'Microphone app', 'stream.monitor': 'false', 'stream.capture.sink': '0' }
}
function microphoneLabels(nodes) {
  const { recordingStreams } = Model.classifyAudioNodes(nodes)
  return Model.uniqueRecordingStreamLabels(Model.microphoneRecordingStreams(recordingStreams))
}
assert.deepEqual(microphoneLabels(monitors), [], 'Desktop meters must stay out of the microphone badge')
update(microphoneLabels(monitors))
assert.equal(notifications.length, 5, 'Desktop meters must stay silent')
update(microphoneLabels([...monitors, microphone]))
assert.equal(notifications.length, 6, 'Starting microphone capture alongside a meter must notify')
assert.equal(notifications[5].at(-1), 'Microphone app is now using the microphone.')

update([])
const manyApps = Array.from({ length: 12 }, (_, i) => `CaptureApp-${i}-${'&'.repeat(80)}`)
update(manyApps)
assert.equal(notifications.length, 7)
const cappedBody = notifications[6].at(-1)
assert(cappedBody.length <= 1024, `Notification body exceeded 1024 chars: ${cappedBody.length}`)
assert(!/&[a-z]*$/.test(cappedBody), 'Truncation must not split an XML entity')

console.log('PASS: one shared capture sender, rapid changes, restart, notification preference and desktop monitors')
