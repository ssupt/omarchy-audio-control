#!/usr/bin/env python3
"""Render deterministic README screenshots and Marketplace preview offscreen.

Runs a private PipeWire graph (no hardware audio, no host state) and renders
the real Panel.qml and AdvancedAudio.qml components under Quickshell offscreen
using an Omarchy theme (default: miasma).
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
SHELL = Path(os.environ.get('AUDIO_TEST_OMARCHY_SHELL', '/usr/share/omarchy/shell'))
THEMES = Path(os.environ.get('AUDIO_TEST_OMARCHY_THEMES', '/usr/share/omarchy/themes'))
SHELL_TPL = Path(os.environ.get(
    'AUDIO_TEST_OMARCHY_SHELL_TPL',
    '/usr/share/omarchy/default/themed/shell.toml.tpl',
))

PIPEWIRE_CONF = """
context.properties = {
    core.daemon = true
    core.name = audio-demo
    support.dbus = false
    mem.warn-mlock = false
}
context.spa-libs = {
    support.* = support/libspa-support
    audio.convert.* = audioconvert/libspa-audioconvert
    audiotestsrc = audiotestsrc/libspa-audiotestsrc
}
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-spa-node-factory }
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-client-device }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-link-factory }
    { name = libpipewire-module-access args = { access.force = unrestricted } }
]
context.objects = [
    { factory = metadata args = { metadata.name = default } }
    { factory = spa-node-factory args = {
        factory.name = support.node.driver
        node.name = Audio-Demo-Driver
        node.group = pipewire.dummy
        priority.driver = 20000
    } }
    { factory = adapter args = {
        factory.name = support.null-audio-sink
        node.name = alsa_output.demo_headphones
        node.nick = "Studio Headphones"
        node.description = "Studio Headphones"
        device.form-factor = headphone
        media.class = Audio/Sink
        audio.position = [ FL FR ]
        adapter.auto-port-config = { mode = dsp monitor = true position = preserve }
    } }
    { factory = adapter args = {
        factory.name = support.null-audio-sink
        node.name = alsa_output.demo_speakers
        node.nick = "Desk Speakers"
        node.description = "Desk Speakers"
        media.class = Audio/Sink
        audio.position = [ FL FR ]
        adapter.auto-port-config = { mode = dsp monitor = true position = preserve }
    } }
    { factory = adapter args = {
        factory.name = support.null-audio-sink
        node.name = omarchy_audio_group_0123456789abcdef
        node.nick = "Desk + Living Room"
        node.description = "Desk + Living Room"
        node.virtual = true
        application.id = ssupt.audio-control
        omarchy.audio.group.id = 0123456789abcdef
        media.class = Audio/Sink
        audio.position = [ FL FR ]
        adapter.auto-port-config = { mode = dsp monitor = true position = preserve }
    } }
    { factory = adapter args = {
        factory.name = audiotestsrc
        node.name = alsa_input.demo_usb_mic
        node.nick = "USB Studio Mic"
        node.description = "USB Studio Mic"
        media.class = Audio/Source
        audio.position = [ FL FR ]
        adapter.auto-port-config = { mode = dsp monitor = true position = preserve }
    } }
    { factory = adapter args = {
        factory.name = audiotestsrc
        node.name = alsa_input.demo_webcam
        node.nick = "Webcam Mic"
        node.description = "Webcam Mic"
        media.class = Audio/Source
        audio.position = [ MONO ]
        adapter.auto-port-config = { mode = dsp monitor = true position = preserve }
    } }
    { factory = adapter args = {
        factory.name = support.null-audio-sink
        node.name = demo_stream_spotify
        application.name = "Spotify"
        application.icon-name = spotify
        media.class = Stream/Output/Audio
        audio.position = [ FL FR ]
        adapter.auto-port-config = { mode = dsp monitor = true position = preserve }
    } }
    { factory = adapter args = {
        factory.name = support.null-audio-sink
        node.name = demo_stream_mpv
        application.name = "mpv"
        application.icon-name = mpv
        media.class = Stream/Output/Audio
        audio.position = [ FL FR ]
        adapter.auto-port-config = { mode = dsp monitor = true position = preserve }
    } }
]
"""

KEYBOARD_PANEL_SHIM = """
import QtQuick
import Quickshell
import qs.Commons
import qs.Commons as Commons

// Offscreen replacement for layer-shell KeyboardPanel: renders the real
// BorderSurface card inside a FloatingWindow so Panel.qml can be captured
// unmodified under QT_QPA_PLATFORM=offscreen.
FloatingWindow {
  id: root

  required property Item anchorItem
  required property QtObject bar
  property var owner: null
  property int margin: Style.gapsOut
  property int padding: Style.spacing.popupPadding
  property int contentWidth: Style.space(280)
  property int contentHeight: Style.space(200)
  property var borderSpec: Border.surfaceSpec("popups", "border", Commons.Color.popups.border, Math.max(1, Style.space(2)))
  property bool centerOnBar: false
  property bool open: false
  property int gap: Style.gapsOut
  property bool popoutSwitching: false
  property bool popoutSwitchClosing: false
  property bool focusPrimed: false
  property bool yielding: false
  property Item focusTarget: null
  property alias cardItem: card
  default property alias contentItem: contentHolder.children

  readonly property real verticalContentInset: padding * 2 + Border.top(borderSpec) + Border.bottom(borderSpec)

  function fittedContentWidth(width, cap) {
    var desired = Math.max(1, Number(width) || 1)
    return Math.round(cap !== undefined && Number(cap) > 0 ? Math.min(desired, Number(cap)) : desired)
  }

  function fittedContentHeight(implicitHeight, cap) {
    var desired = Math.max(root.verticalContentInset, (Number(implicitHeight) || 0) + root.verticalContentInset)
    return Math.round(cap !== undefined && Number(cap) > 0 ? Math.min(desired, Number(cap)) : desired)
  }

  function close() {
    if (owner && "close" in owner) owner.close()
    else root.open = false
  }

  visible: open
  color: "transparent"
  implicitWidth: Math.max(contentWidth, 420)
  implicitHeight: 720

  BorderSurface {
    id: card
    objectName: "demoMixerCard"
    x: 0
    y: 0
    width: root.contentWidth
    height: root.contentHeight
    color: Commons.Color.popups.background
    borderSpec: root.borderSpec
    padding: root.padding
    radius: Style.cornerRadius

    Item {
      id: contentHolder
      anchors.fill: parent
      anchors.topMargin: card.contentTopInset
      anchors.rightMargin: card.contentRightInset
      anchors.bottomMargin: card.contentBottomInset
      anchors.leftMargin: card.contentLeftInset
    }
  }
}
"""

DEMO_QML = r"""
import QtQuick
import QtQuick.Controls
import Quickshell
import Quickshell.Services.Pipewire
import qs.Ui
import qs.Commons
import qs.Commons as Commons

ShellRoot {
  id: root

  readonly property string pluginRoot: PLUGIN_ROOT_URL
  readonly property string outMixer: OUT_MIXER_PATH
  readonly property string outAdvanced: OUT_ADVANCED_PATH
  readonly property string outPreview: OUT_PREVIEW_PATH
  readonly property string logoSvgPath: LOGO_SVG_PATH
  readonly property var themePalette: THEME_PALETTE_JSON

  property var panelItem: null
  property var advancedItem: null
  property var advancedWindow: null
  property var mixerCard: null
  property int stage: 0
  property int waitTicks: 0
  property bool done: false

  function fail(message) {
    console.log("DEMO_RENDER_FAILURE " + message)
    done = true
    Qt.quit()
  }

  function create(relativePath, properties, parentObj) {
    var component = Qt.createComponent(pluginRoot + relativePath)
    if (component.status !== Component.Ready) {
      fail(relativePath + ": " + component.errorString())
      return null
    }
    var obj = component.createObject(parentObj || root, properties || {})
    if (!obj) {
      fail("Could not create " + relativePath)
      return null
    }
    return obj
  }

  function descendants(item) {
    var found = []
    var pending = [item]
    while (pending.length > 0) {
      var next = pending.pop()
      if (!next) continue
      found.push(next)
      if (next.children) {
        for (var i = 0; i < next.children.length; i++) pending.push(next.children[i])
      }
      if (next.data) {
        for (var j = 0; j < next.data.length; j++) {
          var child = next.data[j]
          if (found.indexOf(child) === -1) pending.push(child)
        }
      }
      if (next.contentItem && found.indexOf(next.contentItem) === -1) pending.push(next.contentItem)
    }
    return found
  }

  function findNodeByName(name) {
    var list = Pipewire.nodes ? Pipewire.nodes.values : []
    for (var i = 0; i < list.length; i++) {
      if (list[i] && list[i].name === name) return list[i]
    }
    return null
  }

  function nodeSerialString(node) {
    if (!node || !node.properties) return ""
    var value = node.properties["object.serial"]
    return value === undefined || value === null ? "" : String(value)
  }

  QtObject {
    id: demoService
    property bool ready: true
    property string error: ""
    property bool transactionBusy: false
    property string generation: "demo-gen-1"
    property int catalogRevision: 1
    property var capabilities: ["pcm.probe", "pcm.set", "scenes", "groups", "diagnostics"]
    property var storeErrors: ({})
    property var stores: ({
      settings: {
        version: 1,
        outputOverdrive: false,
        captureNotifications: true,
        compactDevices: true,
        wheelAdjustsSliders: false
      },
      preferences: {
        version: 1,
        defaults: {
          output: "alsa_output.demo_headphones",
          input: "alsa_input.demo_usb_mic"
        },
        bluetoothProfiles: {
          "AA:BB:CC:DD:EE:FF": "a2dp-sink-ldac"
        }
      },
      rules: {
        version: 1,
        appRules: [
          { app: "Spotify", direction: "playback", target: "alsa_output.demo_speakers" }
        ],
        devices: {
          aliases: {},
          favorites: ["alsa_output.demo_headphones"],
          hidden: []
        },
        outputGroups: [
          {
            id: "0123456789abcdef",
            name: "Desk + Living Room",
            sinkName: "omarchy_audio_group_0123456789abcdef",
            members: ["alsa_output.demo_headphones", "alsa_output.demo_speakers"]
          }
        ]
      },
      scenes: {
        version: 1,
        scenes: [
          { name: "Desk" },
          { name: "Headphones" },
          { name: "Calls" }
        ]
      }
    })
    property var outputs: ({
      availability: {
        "alsa_output.demo_headphones": true,
        "alsa_output.demo_speakers": true,
        "omarchy_audio_group_0123456789abcdef": true
      },
      defaultOutput: "alsa_output.demo_headphones",
      volumeTarget: "alsa_output.demo_headphones",
      groups: {}
    })
    property var inputLoopbacks: ({})
    property var routes: ({ playback: {}, recording: {}, error: "" })
    property var master: ({ anyAudible: true, recordingMuted: false, outputsMuted: false })
    property var profiles: [
      {
        name: "alsa_card.demo_dac",
        label: "USB Audio DAC",
        bluetooth: false,
        writable: true,
        activeProfile: "output:analog-stereo+input:analog-stereo",
        profiles: [
          { value: "output:analog-stereo+input:analog-stereo", label: "Analog Stereo Duplex", sinks: 1, sources: 1 },
          { value: "output:analog-stereo", label: "Analog Stereo Output", sinks: 1, sources: 0 },
          { value: "off", label: "Off", sinks: 0, sources: 0 }
        ],
        identity: { generation: "demo-gen-1", id: 101, serial: "101" }
      },
      {
        name: "alsa_card.demo_speakers",
        label: "Desk Speakers",
        bluetooth: false,
        writable: true,
        activeProfile: "output:analog-stereo",
        profiles: [
          { value: "output:analog-stereo", label: "Analog Stereo Output", sinks: 1, sources: 0 },
          { value: "off", label: "Off", sinks: 0, sources: 0 }
        ],
        identity: { generation: "demo-gen-1", id: 102, serial: "102" }
      },
      {
        name: "bluez_card.demo_momentum",
        label: "MOMENTUM 4",
        bluetooth: true,
        writable: true,
        activeProfile: "a2dp-sink-ldac",
        profiles: [
          { value: "a2dp-sink-ldac", label: "High fidelity (LDAC, no microphone)", sinks: 1, sources: 0 },
          { value: "headset-head-unit-msbc", label: "Headset (mSBC, microphone)", sinks: 1, sources: 1 }
        ],
        identity: { generation: "demo-gen-1", id: 103, serial: "103" }
      }
    ]
    property var ports: []
    property var pcmDevices: [
      {
        name: "alsa_output.demo_headphones",
        label: "USB Audio DAC",
        identity: { generation: "demo-gen-1", id: 201, serial: "201" }
      }
    ]
    property var policies: ({
      "bluetooth.autoswitch-to-headset-profile": true,
      "bluetooth.profile-preference": "quality"
    })
    property var snapshot: ({
      connected: true,
      ready: true,
      catalogReady: true,
      catalogRevision: 1,
      generation: "demo-gen-1",
      operation: "",
      automationError: "",
      profiles: profiles,
      ports: ports,
      outputs: outputs,
      routes: routes,
      master: master,
      pcm: { devices: pcmDevices },
      policies: policies,
      stores: stores,
      storeErrors: storeErrors
    })
    signal quickPanelOpened()
    function registerQuickPanel(_panel) {}
    function unregisterQuickPanel(_panel) {}
    function toggleQuickPanel() { return false }
    function identityForNode(node) {
      if (!node) return null
      return { generation: generation, id: node.id, serial: root.nodeSerialString(node) }
    }
    function changeNode(_node, _patch) { return true }
    function request(method, _params, callback) {
      if (typeof callback !== "function") return
      if (method === "pcm.read") {
        Qt.callLater(function() {
          callback({
            overrides: {
              "alsa_output.demo_headphones": { rate: 96000, format: "S24LE" }
            },
            pendingResets: []
          }, null)
        })
        return
      }
      Qt.callLater(function() { callback({ ok: true }, null) })
    }
  }

  QtObject {
    id: demoAppLibrary
    property var iconIndex: ({ spotify: true, mpv: true })
    function iconSource(name) {
      return "file:///usr/share/icons/hicolor/64x64/apps/" + name + ".png"
    }
  }

  QtObject {
    id: demoShell
    property var bar: demoBar
    property var appLibrary: demoAppLibrary
    function serviceFor(id) { return id === "ssupt.audio-control" ? demoService : null }
    function firstPartyServiceFor(_id) { return null }
    function hide(_id) {}
    function show(_id, _payload) {}
  }

  QtObject {
    id: demoBar
    property var shell: demoShell
    property bool activeMonitor: true
    property bool vertical: false
    property string position: "top"
    property real barSize: 28
    property color foreground: Commons.Color.foreground
    property color barForeground: Commons.Color.foreground
    property color background: Commons.Color.background
    property color urgent: Commons.Color.urgent
    property color muted: Commons.Color.muted
    property string fontFamily: Style.font.family
    property var activePopout: null
    function requestPopout(key) { activePopout = key }
    function releasePopout(key) { if (activePopout === key) activePopout = null }
    function isBarWidgetOpen(_id) { return false }
    function summonBarWidget(_id) { return false }
    function hideBarWidget(_id) { return false }
    function showOsd(_icon, _text, _value) {}
    function showTooltip(_item, _text) {}
    function hideTooltip(_item) {}
  }

  FloatingWindow {
    id: barHostWindow
    visible: true
    implicitWidth: 200
    implicitHeight: 40
    color: Commons.Color.background
    Item {
      id: barHost
      anchors.fill: parent
    }
  }

  // Framing window so AdvancedAudio screenshot includes a crisp Omarchy accent border
  FloatingWindow {
    id: advancedFrameWindow
    visible: false
    implicitWidth: 688
    implicitHeight: 924
    color: Commons.Color.background

    Rectangle {
      id: advancedFramedShot
      anchors.fill: parent
      color: Commons.Color.background
      border.width: 2
      border.color: Commons.Color.accent
      radius: Style.cornerRadius

      Image {
        id: advancedRawImage
        anchors.fill: parent
        anchors.margins: 2
        fillMode: Image.PreserveAspectFit
        smooth: false
        cache: false
      }
    }
  }

  // 1672x941 Omarchy Marketplace preview card composed from the real UI captures
  FloatingWindow {
    id: previewWindow
    visible: false
    implicitWidth: 1672
    implicitHeight: 941
    color: "#11120f"

    Item {
      id: previewCard
      anchors.fill: parent

      Rectangle {
        anchors.fill: parent
        gradient: Gradient {
          orientation: Gradient.Horizontal
          GradientStop { position: 0.0; color: "#11120f" }
          GradientStop { position: 0.55; color: "#161813" }
          GradientStop { position: 1.0; color: "#121410" }
        }
      }

      // Subtle atmospheric olive radial glow and decorative equalizer bars
      Canvas {
        id: bgCanvas
        anchors.fill: parent
        onPaint: {
          var ctx = getContext("2d")
          ctx.clearRect(0, 0, width, height)

          // Warm olive glow behind the floating UI windows
          var glow1 = ctx.createRadialGradient(1120, 420, 40, 1120, 420, 560)
          glow1.addColorStop(0.0, "rgba(120, 130, 75, 0.24)")
          glow1.addColorStop(0.55, "rgba(120, 130, 75, 0.08)")
          glow1.addColorStop(1.0, "rgba(120, 130, 75, 0.0)")
          ctx.fillStyle = glow1
          ctx.fillRect(0, 0, width, height)

          // Secondary subtle glow bottom-right
          var glow2 = ctx.createRadialGradient(1420, 820, 20, 1420, 820, 320)
          glow2.addColorStop(0.0, "rgba(143, 161, 87, 0.16)")
          glow2.addColorStop(1.0, "rgba(143, 161, 87, 0.0)")
          ctx.fillStyle = glow2
          ctx.fillRect(0, 0, width, height)

          // Subtle equalizer columns behind the panels
          var heights = [4, 7, 11, 15, 9, 13, 18, 12, 8, 5, 10, 14, 19, 13, 9, 6, 4, 8, 11, 7]
          var startX = 430
          var baseY = height - 48
          for (var c = 0; c < heights.length; c++) {
            var x = startX + c * 22
            for (var r = 0; r < heights[c]; r++) {
              var alpha = Math.max(0.03, 0.14 - r * 0.006)
              ctx.fillStyle = "rgba(143, 161, 87, " + alpha.toFixed(3) + ")"
              ctx.fillRect(x, baseY - r * 14, 14, 9)
            }
          }

          // Right-edge equalizer columns
          var rightHeights = [5, 9, 13, 17, 11, 7, 12, 8, 5]
          var rStartX = 1230
          for (var rc = 0; rc < rightHeights.length; rc++) {
            var rx = rStartX + rc * 22
            for (var rr = 0; rr < rightHeights[rc]; rr++) {
              var rAlpha = Math.max(0.04, 0.17 - rr * 0.008)
              ctx.fillStyle = "rgba(143, 161, 87, " + rAlpha.toFixed(3) + ")"
              ctx.fillRect(rx, baseY - rr * 14, 14, 9)
            }
          }
        }
      }

      // Left brand & feature column
      Column {
        x: 68
        y: 64
        width: 468
        spacing: 0

        Image {
          source: "file://" + root.logoSvgPath
          width: 222
          height: 52
          sourceSize.width: 444
          sourceSize.height: 104
          fillMode: Image.PreserveAspectFit
          smooth: true
        }

        Item { width: 1; height: 42 }

        Text {
          textFormat: Text.PlainText
          text: "ADVANCED"
          font.family: "JetBrainsMono Nerd Font"
          font.pixelSize: 54
          font.bold: true
          font.letterSpacing: 1.5
          color: "#f2f2e8"
        }

        Text {
          textFormat: Text.PlainText
          text: "AUDIO CONTROL"
          font.family: "JetBrainsMono Nerd Font"
          font.pixelSize: 54
          font.bold: true
          font.letterSpacing: 1.5
          color: "#98a95d"
        }

        Item { width: 1; height: 26 }

        Text {
          textFormat: Text.PlainText
          width: parent.width
          text: "PipeWire & WirePlumber audio\ncontrol for Omarchy."
          font.family: "JetBrainsMono Nerd Font"
          font.pixelSize: 22
          lineHeight: 1.35
          color: "#c8c8b6"
        }

        Item { width: 1; height: 44 }

        Column {
          width: parent.width
          spacing: 22

          Repeater {
            model: [
              { icon: "󰘮", label: "Per-app routing & output groups" },
              { icon: "󰌨", label: "Saved scenes & compact mixer" },
              { icon: "󰂯", label: "Bluetooth codecs & autoswitch" },
              { icon: "󰓃", label: "Hardware PCM formats & policies" },
              { icon: "󰍬", label: "Mic privacy, test & diagnostics" }
            ]

            Row {
              spacing: 16
              Text {
                textFormat: Text.PlainText
                text: modelData.icon
                font.family: "JetBrainsMono Nerd Font"
                font.pixelSize: 21
                color: "#98a95d"
                width: 26
                horizontalAlignment: Text.AlignHCenter
                anchors.verticalCenter: parent.verticalCenter
              }
              Text {
                textFormat: Text.PlainText
                text: modelData.label
                font.family: "JetBrainsMono Nerd Font"
                font.pixelSize: 19
                color: "#d4d4c2"
                anchors.verticalCenter: parent.verticalCenter
              }
            }
          }
        }

        Item { width: 1; height: 64 }

        Row {
          spacing: 14
          Repeater {
            model: ["󰂯", "󰒃", "󰌨", "󰘮", "󰒓"]
            Rectangle {
              width: 54
              height: 54
              radius: 10
              color: "#1a1c15"
              border.width: 1
              border.color: "#4d5630"
              Text {
                anchors.centerIn: parent
                textFormat: Text.PlainText
                text: modelData
                font.family: "JetBrainsMono Nerd Font"
                font.pixelSize: 23
                color: "#98a95d"
              }
            }
          }
        }
      }

      // Soft drop shadow behind Advanced window
      Rectangle {
        x: previewAdvancedFrame.x + 12
        y: previewAdvancedFrame.y + 16
        width: previewAdvancedFrame.width
        height: previewAdvancedFrame.height
        radius: 6
        color: "#000000"
        opacity: 0.45
      }

      // Real Advanced Audio Control capture
      Rectangle {
        id: previewAdvancedFrame
        x: 616
        y: 52
        width: 632
        height: 820
        color: "#222222"
        clip: true

        Image {
          id: previewAdvancedImg
          anchors.fill: parent
          fillMode: Image.PreserveAspectFit
          smooth: true
          mipmap: true
          cache: false
        }
      }

      // Soft drop shadow behind Quick Mixer card
      Rectangle {
        x: previewMixerFrame.x + 12
        y: previewMixerFrame.y + 16
        width: previewMixerFrame.width
        height: previewMixerFrame.height
        radius: 6
        color: "#000000"
        opacity: 0.55
      }

      // Real Quick Mixer capture
      Rectangle {
        id: previewMixerFrame
        x: 1206
        y: 182
        width: 386
        height: 606
        color: "#222222"
        clip: true

        Image {
          id: previewMixerImg
          anchors.fill: parent
          fillMode: Image.PreserveAspectFit
          smooth: true
          mipmap: true
          cache: false
        }
      }
    }
  }

  Component.onCompleted: {
    panelItem = create("qml/panels/Panel.qml", {
      bar: demoBar,
      service: demoService,
      manageIpc: false
    }, barHost)
    if (!panelItem) return

    advancedItem = create("qml/panels/AdvancedAudio.qml", {
      service: demoService,
      shell: demoShell
    }, root)
    if (!advancedItem) return

    advancedWindow = descendants(advancedItem).find(function(item) {
      return item.title === "Advanced Audio Control"
    })
    if (!advancedWindow) {
      fail("AdvancedAudio FloatingWindow not found")
      return
    }
    mixerCard = descendants(panelItem).find(function(item) {
      return item.objectName === "demoMixerCard"
    })
    if (!mixerCard) {
      fail("Mixer BorderSurface card not found")
      return
    }
  }

  Timer {
    interval: 150
    running: !root.done
    repeat: true
    onTriggered: {
      if (root.stage === 0) {
        var hp = root.findNodeByName("alsa_output.demo_headphones")
        var spk = root.findNodeByName("alsa_output.demo_speakers")
        var mic = root.findNodeByName("alsa_input.demo_usb_mic")
        var spotify = root.findNodeByName("demo_stream_spotify")
        var mpv = root.findNodeByName("demo_stream_mpv")
        var ready = hp && spk && mic && spotify && mpv
          && hp.ready && spk.ready && mic.ready && spotify.ready && mpv.ready
          && hp.audio && spk.audio && mic.audio && spotify.audio && mpv.audio
          && Pipewire.defaultAudioSink && Pipewire.defaultAudioSource
        if (!ready) {
          root.waitTicks++
          if (root.waitTicks === 10 || root.waitTicks === 30) {
            console.log("WAITING nodes=" + (Pipewire.nodes ? Pipewire.nodes.values.length : -1)
              + " hp=" + !!hp + " spk=" + !!spk + " mic=" + !!mic
              + " spotify=" + !!spotify + " mpv=" + !!mpv
              + " defSink=" + !!Pipewire.defaultAudioSink
              + " defSrc=" + !!Pipewire.defaultAudioSource)
          }
          if (root.waitTicks > 40) root.fail("Timed out waiting for private PipeWire demo nodes")
          return
        }
        console.log("STAGE_0_READY")

        // Configure deterministic demo volumes and channel balance
        hp.audio.muted = false
        hp.audio.volumes = [0.76, 0.76]
        spk.audio.muted = false
        spk.audio.volumes = [0.64, 0.64]
        mic.audio.muted = false
        mic.audio.volumes = [0.88, 0.88]
        spotify.audio.muted = false
        spotify.audio.volumes = [0.54, 0.54]
        mpv.audio.muted = false
        mpv.audio.volumes = [0.78, 0.78]

        // Populate live stream routes so Spotify shows pinned to Desk Speakers
        var hpSerial = root.nodeSerialString(hp)
        var spkSerial = root.nodeSerialString(spk)
        var spotifySerial = root.nodeSerialString(spotify)
        var mpvSerial = root.nodeSerialString(mpv)
        var nextRoutes = { playback: {}, recording: {}, error: "" }
        nextRoutes.playback[spotifySerial] = { target: spkSerial, mode: "override" }
        nextRoutes.playback[mpvSerial] = { target: hpSerial, mode: "default" }
        demoService.routes = nextRoutes

        // Open both surfaces
        root.panelItem.open()
        root.panelItem.inputPeakHold = 0.28
        root.advancedItem.activeTab = 0
        root.advancedItem.openRequested = true
        root.advancedWindow.implicitWidth = 684
        root.advancedWindow.implicitHeight = 1004
        root.advancedWindow.visible = true
        root.advancedItem.refreshDeviceCatalog()
        // Paint the Miasma window background inside FocusScope so offscreen
        // grabToImage preserves the authentic surface color rather than black.
        var advRootInit = root.advancedWindow.contentItem.children[0]
        if (advRootInit) {
          Qt.createQmlObject(
            'import QtQuick; Rectangle { anchors.fill: parent; z: -10; color: "' + Commons.Color.background + '" }',
            advRootInit
          )
        }
        root.stage = 1
        root.waitTicks = 0
      } else if (root.stage === 1) {
        root.waitTicks++
        // Wait for PipeWire volume callbacks, PCM read, and QML layout to settle
        if (root.waitTicks < 8) return
        root.panelItem.inputPeakHold = 0.28
        root.panelItem.cursorActive = false
        root.advancedItem.cursorActive = false
        root.stage = 2
        root.waitTicks = 0
      } else if (root.stage === 2) {
        root.waitTicks++
        if (root.waitTicks < 3) return
        root.stage = 3
        console.log("STAGE_3_GRAB_MIXER visible=" + root.mixerCard.visible + " size=" + root.mixerCard.width + "x" + root.mixerCard.height
          + " sinks=" + root.panelItem.displayAudioSinks.length
          + " sources=" + root.panelItem.displayAudioSources.length
          + " streams=" + root.panelItem.displayAudioStreams.length)
        root.mixerCard.grabToImage(function(result) {
          if (!result.saveToFile(root.outMixer)) {
            root.fail("Failed saving " + root.outMixer)
            return
          }
          console.log("SAVED_MIXER " + Math.round(root.mixerCard.width) + "x" + Math.round(root.mixerCard.height))
          root.stage = 4
        })
      } else if (root.stage === 4) {
        root.stage = 5
        var rawAdvPath = root.outAdvanced + ".raw.png"
        var advRoot = root.advancedWindow.contentItem.children[0]
        if (!advRoot) {
          root.fail("AdvancedAudio FocusScope child not found")
          return
        }
        advRoot.grabToImage(function(result) {
          if (!result.saveToFile(rawAdvPath)) {
            root.fail("Failed saving " + rawAdvPath)
            return
          }
          var advW = Math.round(advRoot.width)
          var advH = Math.round(advRoot.height)
          advancedFrameWindow.implicitWidth = advW + 4
          advancedFrameWindow.implicitHeight = advH + 4
          advancedRawImage.source = "file://" + rawAdvPath
          advancedFrameWindow.visible = true
          root.stage = 6
          root.waitTicks = 0
        })
      } else if (root.stage === 6) {
        if (advancedRawImage.status !== Image.Ready) return
        root.waitTicks++
        if (root.waitTicks < 2) return
        root.stage = 7
        advancedFramedShot.grabToImage(function(result) {
          if (!result.saveToFile(root.outAdvanced)) {
            root.fail("Failed saving " + root.outAdvanced)
            return
          }
          var fw = Math.round(advancedFramedShot.width)
          var fh = Math.round(advancedFramedShot.height)
          console.log("SAVED_ADVANCED " + fw + "x" + fh)
          // Place both real captures side-by-side with clear breathing room so
          // every toggle, slider, and tab stays readable in the Marketplace card.
          var advAspect = fw / Math.max(1, fh)
          var advH = 840
          var advW = Math.round(advH * advAspect)
          previewAdvancedFrame.width = advW
          previewAdvancedFrame.height = advH
          previewAdvancedFrame.x = 568
          previewAdvancedFrame.y = Math.round((941 - advH) / 2)

          previewAdvancedImg.source = "file://" + root.outAdvanced
          previewMixerImg.source = "file://" + root.outMixer
          previewWindow.visible = true
          bgCanvas.requestPaint()
          root.stage = 8
          root.waitTicks = 0
        })
      } else if (root.stage === 8) {
        if (previewAdvancedImg.status !== Image.Ready || previewMixerImg.status !== Image.Ready) return
        var mixAspect = previewMixerImg.implicitWidth / Math.max(1, previewMixerImg.implicitHeight)
        var mixW = 404
        var mixH = Math.min(720, Math.round(mixW / mixAspect))
        mixW = Math.round(mixH * mixAspect)
        previewMixerFrame.width = mixW
        previewMixerFrame.height = mixH
        previewMixerFrame.x = 1672 - mixW - 58
        previewMixerFrame.y = Math.round((941 - mixH) / 2)
        root.waitTicks++
        if (root.waitTicks < 3) return
        root.stage = 9
        previewCard.grabToImage(function(result) {
          if (!result.saveToFile(root.outPreview)) {
            root.fail("Failed saving " + root.outPreview)
            return
          }
          console.log("SAVED_PREVIEW " + Math.round(previewCard.width) + "x" + Math.round(previewCard.height))
          console.log("DEMO_RENDER_SUCCESS")
          root.done = true
          Qt.quit()
        })
      }
    }
  }
}
"""


def parse_colors_toml(path: Path) -> dict[str, str]:
    colors = {}
    for line in path.read_text().splitlines():
        match = re.match(r'^\s*([a-z0-9_]+)\s*=\s*"([^"]+)"', line)
        if match:
            colors[match.group(1)] = match.group(2)
    return colors


def render_shell_toml(colors: dict[str, str]) -> str:
    accent = colors.get('accent', '#78824b')
    fg = colors.get('foreground', '#c2c2b0')
    text = SHELL_TPL.read_text()
    text = text.replace('{{ shell_gradient hyprland_active_border accent }}', accent)
    text = text.replace('{{ shell_gradient hyprland_active_border foreground }}', fg)
    for key, value in colors.items():
        text = text.replace('{{ ' + key + ' }}', value)
    return text


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--theme', default='miasma', help='Omarchy theme name (default: miasma)')
    parser.add_argument('--out-dir', type=Path, default=ROOT, help='Output directory for PNG files')
    args = parser.parse_args()

    theme_colors_path = THEMES / args.theme / 'colors.toml'
    if not theme_colors_path.is_file():
        raise SystemExit(f'Theme colors not found: {theme_colors_path}')
    if not (SHELL / 'Ui').is_dir() or not (SHELL / 'Commons').is_dir():
        raise SystemExit(f'Omarchy shell directory missing: {SHELL}')

    colors = parse_colors_toml(theme_colors_path)
    out_dir = args.out_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    out_mixer = out_dir / 'screenshot-mixer.png'
    out_advanced = out_dir / 'screenshot-advanced.png'
    out_preview = out_dir / 'preview.png'

    with tempfile.TemporaryDirectory(prefix='audio-demo-render-') as temporary:
        work = Path(temporary)
        # Set up isolated Omarchy theme under fake HOME
        theme_dir = work / '.local/state/omarchy/current/theme'
        theme_dir.mkdir(parents=True)
        (theme_dir / 'colors.toml').write_text(theme_colors_path.read_text())
        (theme_dir / 'shell.toml').write_text(render_shell_toml(colors))

        # Mirror Omarchy Ui/ and Commons/, replacing only KeyboardPanel.qml for offscreen capture
        ui_dir = work / 'Ui'
        ui_dir.mkdir()
        for entry in (SHELL / 'Ui').iterdir():
            if entry.name == 'KeyboardPanel.qml':
                continue
            (ui_dir / entry.name).symlink_to(entry)
        (ui_dir / 'KeyboardPanel.qml').write_text(KEYBOARD_PANEL_SHIM)
        (work / 'Commons').symlink_to(SHELL / 'Commons', target_is_directory=True)

        # Start private PipeWire server
        pw_conf = work / 'pipewire.conf'
        pw_conf.write_text(PIPEWIRE_CONF)
        env = {k: os.environ[k] for k in ('PATH', 'LANG', 'XDG_DATA_DIRS') if k in os.environ}
        env.update(
            HOME=str(work),
            XDG_RUNTIME_DIR=str(work),
            PIPEWIRE_RUNTIME_DIR=str(work),
            PIPEWIRE_REMOTE='audio-demo',
            XDG_CONFIG_HOME=str(work / 'config'),
            XDG_STATE_HOME=str(work / '.local/state'),
            XDG_CACHE_HOME=str(work / 'cache'),
            PULSE_SERVER='unix:' + str(work / 'absent-pulse'),
            DBUS_SYSTEM_BUS_ADDRESS='unix:path=' + str(work / 'absent-bus'),
            QT_QPA_PLATFORM='offscreen',
            QT_QUICK_BACKEND='software',
        )

        pw_log = (work / 'pipewire.log').open('w+')
        pw_proc = subprocess.Popen(
            ['pipewire', '-c', str(pw_conf)],
            env=env,
            stdout=pw_log,
            stderr=pw_log,
        )
        try:
            deadline = time.monotonic() + 10
            while not (work / 'audio-demo').exists():
                if time.monotonic() > deadline:
                    raise RuntimeError('Private PipeWire server did not start')
                time.sleep(0.05)

            # Set default sink and source via pw-metadata
            for key, name in (
                ('default.audio.sink', 'alsa_output.demo_headphones'),
                ('default.configured.audio.sink', 'alsa_output.demo_headphones'),
                ('default.audio.source', 'alsa_input.demo_usb_mic'),
                ('default.configured.audio.source', 'alsa_input.demo_usb_mic'),
            ):
                subprocess.run(
                    ['pw-metadata', '-n', 'default', '0', key, json.dumps({'name': name}), 'Spa:String:JSON'],
                    env=env,
                    check=True,
                    stdout=subprocess.DEVNULL,
                    stderr=pw_log,
                    timeout=5,
                )

            logo_svg = work / 'omarchy-logo.svg'
            logo_source = Path('/usr/share/omarchy/logo.svg')
            if logo_source.is_file():
                logo_svg.write_text(logo_source.read_text().replace('fill="#000"', 'fill="#f2f2e8"'))
            else:
                logo_svg.write_text('<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>')

            qml = (
                DEMO_QML
                .replace('PLUGIN_ROOT_URL', json.dumps(ROOT.as_uri() + '/'))
                .replace('OUT_MIXER_PATH', json.dumps(str(out_mixer)))
                .replace('OUT_ADVANCED_PATH', json.dumps(str(out_advanced)))
                .replace('OUT_PREVIEW_PATH', json.dumps(str(out_preview)))
                .replace('LOGO_SVG_PATH', json.dumps(str(logo_svg)))
                .replace('THEME_PALETTE_JSON', json.dumps(colors))
            )
            fixture = work / 'shell.qml'
            fixture.write_text(qml)

            try:
                result = subprocess.run(
                    ['dbus-run-session', '--', 'quickshell', '--no-color', '--path', str(fixture)],
                    env=env,
                    capture_output=True,
                    text=True,
                    timeout=15,
                )
            except subprocess.TimeoutExpired as exc:
                for stream in (exc.stdout, exc.stderr):
                    if stream:
                        print(stream.decode('utf-8', 'replace') if isinstance(stream, bytes) else stream, file=sys.stderr)
                return 1
            output = result.stdout + result.stderr
            if result.returncode != 0 or 'DEMO_RENDER_SUCCESS' not in output:
                print(output, file=sys.stderr)
                return 1
            for line in output.splitlines():
                if 'SAVED_' in line:
                    print(line.split('SAVED_', 1)[1].strip())
        finally:
            if pw_proc.poll() is None:
                pw_proc.terminate()
                try:
                    pw_proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pw_proc.kill()
            pw_log.close()
            raw_adv = Path(str(out_advanced) + '.raw.png')
            if raw_adv.exists():
                raw_adv.unlink()

    return 0


if __name__ == '__main__':
    raise SystemExit(main())
