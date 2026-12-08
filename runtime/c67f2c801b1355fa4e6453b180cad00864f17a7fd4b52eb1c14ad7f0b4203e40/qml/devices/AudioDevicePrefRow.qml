import QtQuick
import QtQuick.Controls
import qs.Ui
import qs.Commons
import qs.Commons as Commons

CursorSurface {
  id: root

  required property string deviceName
  required property string title
  required property bool favorite
  required property bool hidden
  required property bool editingAlias
  required property string aliasValue
  required property bool busy
  property int keyboardControl: 0
  property color urgent: Commons.Color.urgent
  property string fontFamily: Style.font.family

  signal aliasEditStarted()
  signal aliasCommitted(string text)
  signal aliasCancelled()
  signal favoriteToggled()
  signal hiddenToggled()
  signal cursorRequested()

  readonly property bool interactive: !root.busy
  function keyboardTarget(index) {
    if (index === 1) return favoriteButton
    if (index === 2) return hiddenButton
    return renameButton
  }

  width: parent ? parent.width : 0
  implicitHeight: prefContent.implicitHeight + Style.space(18)
  bordered: true

  // Keep row activation below the explicit action buttons so a favorite,
  // visibility, or edit-confirmation click cannot also start a rename.
  MouseArea {
    anchors.fill: parent
    enabled: !root.editingAlias && root.interactive
    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
    onClicked: root.aliasEditStarted()
  }

  Row {
    id: prefContent
    anchors.left: parent.left
    anchors.right: parent.right
    anchors.verticalCenter: parent.verticalCenter
    anchors.leftMargin: Style.space(12)
    anchors.rightMargin: Style.space(12)
    spacing: Style.space(10)

    Column {
      width: parent.width - prefActions.width - parent.spacing
      anchors.verticalCenter: parent.verticalCenter
      spacing: Style.space(3)

      Text {
        textFormat: Text.PlainText
        id: titleText
        width: parent.width
        visible: !root.editingAlias
        text: root.title
        color: root.hidden ? Qt.darker(root.foreground, 1.6) : root.foreground
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
        font.bold: true
        font.strikeout: root.hidden
        elide: Text.ElideRight
      }

      Text {
        textFormat: Text.PlainText
        id: deviceCodeText
        width: parent.width
        visible: !root.editingAlias
        text: root.deviceName
        color: Qt.darker(root.foreground, 1.5)
        font.family: root.fontFamily
        font.pixelSize: Style.font.caption
        elide: Text.ElideRight
      }

      TextField {
        id: aliasField
        visible: root.editingAlias
        enabled: root.interactive
        width: parent.width
        // Occupy the title and device-code slots together so the outer
        // rectangle keeps its size while renaming.
        implicitHeight: titleText.implicitHeight + Style.space(3)
          + deviceCodeText.implicitHeight
        text: root.aliasValue
        maximumLength: 80
        placeholderText: "Custom name"
        color: root.foreground
        placeholderTextColor: Qt.darker(root.foreground, 1.8)
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
        selectByMouse: true
        verticalAlignment: TextInput.AlignVCenter
        background: Rectangle {
          color: "transparent"
          border.width: 1
          border.color: Commons.Color.accent
          radius: Style.cornerRadius
        }
        onVisibleChanged: {
          if (!visible) return
          text = root.aliasValue
          forceActiveFocus()
          selectAll()
        }
        onAccepted: root.aliasCommitted(text)
        Keys.onEscapePressed: root.aliasCancelled()
      }
    }

    Row {
      id: prefActions
      anchors.verticalCenter: parent.verticalCenter
      spacing: Style.space(4)

      // While renaming, only the actions that belong to the edit remain.
      PanelActionButton {
        visible: root.editingAlias
        iconText: "󰄬"
        tooltipText: "Save name"
        foreground: root.foreground
        fontFamily: root.fontFamily
        bordered: true
        enabled: root.enabled && root.interactive
        onClicked: root.aliasCommitted(aliasField.text)
      }

      PanelActionButton {
        visible: root.editingAlias
        iconText: "󰅖"
        tooltipText: "Cancel renaming"
        foreground: root.foreground
        hoverColor: root.urgent
        fontFamily: root.fontFamily
        bordered: true
        enabled: root.enabled && root.interactive
        onClicked: root.aliasCancelled()
      }

      PanelActionButton {
        id: renameButton
        visible: !root.editingAlias
        iconText: "󰏫"
        tooltipText: "Rename device"
        foreground: root.foreground
        fontFamily: root.fontFamily
        bordered: true
        enabled: root.enabled && root.interactive
        hasCursor: root.hasCursor && root.keyboardControl === 0
        onClicked: root.aliasEditStarted()
      }

      PanelActionButton {
        id: favoriteButton
        visible: !root.editingAlias
        iconText: root.favorite ? "󰓎" : "󰓒"
        tooltipText: root.favorite ? "Remove from favorites" : "Add to favorites"
        foreground: root.favorite ? Commons.Color.accent : root.foreground
        fontFamily: root.fontFamily
        bordered: true
        enabled: root.enabled && root.interactive
        hasCursor: root.hasCursor && root.keyboardControl === 1
        onClicked: root.favoriteToggled()
      }

      PanelActionButton {
        id: hiddenButton
        visible: !root.editingAlias
        iconText: "󰈉"
        tooltipText: root.hidden ? "Show device" : "Hide device"
        foreground: root.hidden ? root.urgent : root.foreground
        hoverColor: root.urgent
        fontFamily: root.fontFamily
        bordered: true
        enabled: root.enabled && root.interactive
        hasCursor: root.hasCursor && root.keyboardControl === 2
        onClicked: root.hiddenToggled()
      }
    }
  }

  MouseArea {
    anchors.fill: parent
    enabled: !root.editingAlias
    acceptedButtons: Qt.NoButton
    hoverEnabled: true
    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
    onContainsMouseChanged: if (containsMouse) root.cursorRequested()
  }

}
