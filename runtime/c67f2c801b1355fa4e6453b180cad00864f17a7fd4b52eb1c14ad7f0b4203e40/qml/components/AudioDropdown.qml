import QtQuick
import QtQuick.Controls as QQC
import qs.Ui
import qs.Commons
import qs.Commons as Commons

Item {
  id: root

  property string label: ""
  property string value: ""
  property var options: []
  property bool multiple: false
  property var values: []
  property string triggerLabel: "Choose an option"
  property string emptyText: "No options available"
  property string searchPlaceholder: "Search"
  property string noMatchesText: "No matches"
  property bool triggerFocusable: false

  property color foreground: Commons.Color.popups.text
  property color background: Commons.Color.popups.background
  property color popupBorder: Commons.Color.popups.border
  property color accent: Commons.Color.accent
  property string fontFamily: Style.font.family
  property int rowHeight: Style.spacing.controlHeight
  property int popupRowHeight: Style.space(34)
  property bool showLabel: true
  property string popupDirection: "down"
  property int popupWidth: 0
  property int popupOffsetX: 0
  property bool chevronOnly: false
  property bool showChevron: true
  property bool triggerChrome: true
  property bool hasCursor: false

  readonly property bool popupOpen: menu.visible
  readonly property bool searchable: options.length > 8

  signal changed(string value)
  signal selectionChanged(var values)
  signal hovered(bool isHovered)

  function open() {
    if (enabled && visible) menu.open()
  }
  function close() { menu.close() }
  function toggle() { if (popupOpen) close(); else open() }

  onEnabledChanged: if (!enabled) close()
  onVisibleChanged: if (!visible) close()

  function optionValue(option) {
    return option && typeof option === "object" ? String(option.value) : String(option)
  }
  function optionLabel(option) {
    return option && typeof option === "object" ? String(option.label ?? option.value) : String(option)
  }
  function isSelected(option) {
    var key = optionValue(option)
    return multiple ? values.indexOf(key) >= 0 : key === value
  }
  function currentLabel() {
    if (multiple) {
      if (values.length > 1) return values.length + " selected"
      if (values.length === 0) return ""
    }
    var key = multiple ? values[0] : value
    var option = options.find(function(entry) { return optionValue(entry) === key })
    return option === undefined ? key : optionLabel(option)
  }
  function commit(option) {
    if (option === null || option === undefined) return
    var key = optionValue(option)
    if (!multiple) {
      menu.dismiss()
      changed(key)
      return
    }
    var selected = values.slice()
    var index = selected.indexOf(key)
    if (index >= 0) selected.splice(index, 1)
    else selected.push(key)
    selectionChanged(selected)
  }

  implicitWidth: Style.spacing.dropdownWidth
  implicitHeight: content.implicitHeight

  Column {
    id: content
    width: parent.width
    spacing: Style.spacing.labelGap

    Text {
      textFormat: Text.PlainText
      visible: root.showLabel && root.label !== ""
      width: parent.width
      text: root.label
      color: Qt.darker(root.foreground, 1.4)
      font.family: root.fontFamily
      font.pixelSize: Style.font.caption
      font.bold: true
      elide: Text.ElideRight
    }

    BorderSurface {
      id: trigger
      width: parent.width
      height: root.rowHeight
      radius: Style.cornerRadius
      readonly property bool focused: activeFocus || root.popupOpen
      readonly property bool hot: triggerHover.hovered || root.hasCursor
      color: root.triggerChrome
        ? Style.controlFill(focused, hot, root.foreground, root.accent) : "transparent"
      borderSpec: root.triggerChrome
        ? Border.controlSpec(focused ? "focus" : (hot ? "hover-cursor" : "normal"),
            root.foreground, root.accent)
        : Border.none()
      activeFocusOnTab: root.triggerFocusable
      Accessible.role: Accessible.ComboBox
      Accessible.name: root.label || root.currentLabel() || root.triggerLabel
      Accessible.onPressAction: root.toggle()

      HoverHandler {
        id: triggerHover
        onHoveredChanged: root.hovered(hovered)
      }

      Keys.onPressed: function(event) {
        if ([Qt.Key_Return, Qt.Key_Enter, Qt.Key_Space, Qt.Key_Down].includes(event.key)) {
          root.toggle()
          event.accepted = true
        }
      }

      Text {
        id: triggerLabel
        textFormat: Text.PlainText
        visible: !root.chevronOnly
        anchors.left: parent.left
        anchors.right: chevron.visible ? chevron.left : parent.right
        anchors.verticalCenter: parent.verticalCenter
        anchors.leftMargin: trigger.borderLeft + Style.spacing.controlPaddingX
        anchors.rightMargin: Style.spacing.controlGap
        text: root.currentLabel() || root.triggerLabel
        color: root.currentLabel() ? root.foreground : Qt.darker(root.foreground, 1.4)
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
        elide: Text.ElideRight
      }

      Text {
        id: chevron
        textFormat: Text.PlainText
        visible: root.showChevron
        anchors.right: root.chevronOnly ? undefined : parent.right
        anchors.horizontalCenter: root.chevronOnly ? parent.horizontalCenter : undefined
        anchors.verticalCenter: parent.verticalCenter
        anchors.rightMargin: root.chevronOnly ? 0 : trigger.borderRight + Style.spacing.controlGap
        text: root.popupOpen ? "󰅃" : "󰅀"
        color: root.popupOpen ? root.accent : Qt.darker(root.foreground, 1.25)
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
      }

      PanelToolTip {
        visible: triggerHover.hovered && triggerLabel.truncated && !root.popupOpen && !root.chevronOnly
        text: triggerLabel.text
      }

      TapHandler {
        cursorShape: Qt.PointingHandCursor
        onTapped: {
          trigger.forceActiveFocus()
          root.toggle()
        }
      }

      QQC.Popup {
        id: menu
        objectName: "audioDropdownPopup"
        popupType: QQC.Popup.Item
        focus: true
        closePolicy: QQC.Popup.CloseOnEscape | QQC.Popup.CloseOnPressOutsideParent

        readonly property Item windowContent: trigger.Window.window ? trigger.Window.window.contentItem : null
        readonly property real edge: Style.space(8)
        readonly property real gap: Style.space(4)
        property point anchor: Qt.point(0, 0)
        readonly property real spaceAbove: anchor.y - gap - edge
        readonly property real spaceBelow: windowContent ? windowContent.height - anchor.y - trigger.height - gap - edge : preferredHeight
        readonly property bool canOpenLeft: anchor.x >= width + gap + edge
        readonly property bool canOpenRight: windowContent
          && windowContent.width - anchor.x - trigger.width >= width + gap + edge
        readonly property bool left: root.popupDirection === "left" ? canOpenLeft : root.popupDirection === "right" && !canOpenRight && canOpenLeft
        readonly property bool right: root.popupDirection === "right" ? canOpenRight : root.popupDirection === "left" && !canOpenLeft && canOpenRight
        readonly property bool above: root.popupDirection === "up"
          ? spaceAbove >= preferredHeight || spaceAbove >= spaceBelow
          : spaceBelow < preferredHeight && spaceAbove > spaceBelow
        readonly property real searchHeight: root.searchable ? Style.space(44) : 0
        readonly property real preferredHeight: Math.max(1, Math.min(root.options.length, 8))
          * root.popupRowHeight + searchHeight + topPadding + bottomPadding
        readonly property real windowHeight: windowContent ? Math.max(0, windowContent.height - edge * 2) : preferredHeight
        readonly property real verticalSpace: above ? spaceAbove : spaceBelow
        readonly property real horizontalAnchor: root.LayoutMirroring.enabled ? trigger.width - width : 0
        property Item previousFocus: null

        width: {
          var desired = Math.max(root.popupWidth || trigger.width, Style.space(300))
          return windowContent ? Math.min(desired, Math.max(0, windowContent.width - edge * 2)) : desired
        }
        height: {
          if (left || right) return Math.min(preferredHeight, windowHeight)
          var minimum = searchHeight + root.popupRowHeight + topPadding + bottomPadding
          return Math.min(preferredHeight, windowHeight, Math.max(minimum, verticalSpace))
        }
        x: {
          var offsetX = root.LayoutMirroring.enabled ? -root.popupOffsetX : root.popupOffsetX
          var wanted = left ? -width - gap : (right ? trigger.width + gap : horizontalAnchor + offsetX)
          if (!windowContent) return wanted
          return Math.max(edge - anchor.x, Math.min(wanted, windowContent.width - edge - width - anchor.x))
        }
        y: {
          var wanted = left || right ? (trigger.height - height) / 2 : (above ? -height - gap : trigger.height + gap)
          if (!windowContent) return wanted
          return Math.max(edge - anchor.y, Math.min(wanted, windowContent.height - edge - height - anchor.y))
        }

        padding: Style.space(6)
        background: BorderSurface {
          color: root.background
          borderSpec: Border.localOrSurfaceSpec("popups", "border", root.popupBorder,
            Commons.Color.popups.border, Style.normalBorderWidth)
          radius: Style.cornerRadius
        }
        enter: Transition {
          NumberAnimation { property: "opacity"; from: 0; to: 1; duration: Style.duration(100); easing.type: Easing.OutCubic }
        }

        function place() {
          if (!windowContent) return
          var next = trigger.mapToItem(windowContent, 0, 0)
          if (next.x !== anchor.x || next.y !== anchor.y) anchor = next
        }
        function dismiss() {
          close()
          var target = previousFocus || trigger
          if (target.visible && target.enabled) target.forceActiveFocus()
        }
        function move(step) {
          if (list.count <= 0) { list.currentIndex = -1; return }
          list.currentIndex = Math.max(0, Math.min(list.count - 1, list.currentIndex + step))
        }

        function focusOptions() {
          if (!visible || search.activeFocus || list.activeFocus) return
          if (root.searchable) search.forceActiveFocus()
          else list.forceActiveFocus()
        }

        onAboutToShow: {
          previousFocus = trigger.Window.window ? trigger.Window.window.activeFocusItem : null
          place()
          search.clear()
          list.restoreSelection()
        }
        onVisibleChanged: if (visible) Qt.callLater(focusOptions)

        onOpened: {
          focusOptions()
          if (list.currentIndex >= 0) list.positionViewAtIndex(list.currentIndex, ListView.Contain)
        }

        // The trigger can move while a scroll view is still decelerating.
        Timer { interval: 50; repeat: true; running: menu.visible; onTriggered: menu.place() }

        contentItem: Item {
          QQC.TextField {
            id: search
            objectName: "audioDropdownSearch"
            visible: root.searchable
            width: parent.width
            height: root.searchable ? menu.searchHeight - Style.space(4) : 0
            placeholderText: root.searchPlaceholder
            Accessible.name: placeholderText
            color: root.foreground
            placeholderTextColor: Qt.darker(root.foreground, 1.45)
            selectionColor: root.accent
            selectedTextColor: root.background
            font.family: root.fontFamily
            font.pixelSize: Style.font.body
            leftPadding: Style.space(10)
            rightPadding: search.text === "" ? Style.space(10) : clearSearch.width + Style.space(8)
            selectByMouse: true
            background: Rectangle {
              radius: Style.cornerRadius
              color: Style.normalFillFor(root.foreground, root.accent)
              border.color: search.activeFocus ? Style.focusBorderFor(root.foreground, root.accent) : "transparent"
            }

            Keys.onEscapePressed: menu.dismiss()
            Keys.onDownPressed: {
              if (list.count > 0) {
                if (list.currentIndex < 0) menu.move(1)
                list.keyboardNavigating = true
                list.forceActiveFocus()
              }
            }
            onAccepted: if (list.currentIndex >= 0 && list.currentIndex < list.count) root.commit(list.model[list.currentIndex])
          }

          Button {
            id: clearSearch
            anchors.right: search.right
            anchors.rightMargin: Style.space(3)
            anchors.verticalCenter: search.verticalCenter
            visible: search.visible && search.text !== ""
            iconText: "󰅖"
            tooltipText: "Clear search"
            foreground: root.foreground
            onClicked: {
              search.clear()
              search.forceActiveFocus()
            }
          }

          Text {
            textFormat: Text.PlainText
            visible: list.count === 0
            anchors.centerIn: list
            text: search.text === "" ? root.emptyText : root.noMatchesText
            color: Qt.darker(root.foreground, 1.35)
            font.family: root.fontFamily
            font.pixelSize: Style.font.body
          }

          ListView {
            id: list
            objectName: "audioDropdownOptions"
            anchors.fill: parent
            anchors.topMargin: menu.searchHeight
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            keyNavigationEnabled: false
            readonly property bool overflows: count * root.popupRowHeight > height
            readonly property real scrollGutter: overflows ? scrollbar.width + Style.space(3) : 0
            readonly property real optionWidth: width - scrollGutter
            readonly property real optionX: root.LayoutMirroring.enabled ? scrollGutter : 0
            readonly property int hoveredIndex: listHover.hovered
              && listHover.point.position.x >= optionX
              && listHover.point.position.x < optionX + optionWidth
              ? indexAt(listHover.point.position.x + contentX, listHover.point.position.y + contentY) : -1
            property bool keyboardNavigating: false
            model: {
              var query = root.searchable ? search.text.trim().toLowerCase() : ""
              if (!query) return root.options
              var terms = query.split(/\s+/)
              return root.options.filter(function(option) {
                var text = root.optionLabel(option).toLowerCase()
                return terms.every(function(term) { return text.includes(term) })
              })
            }
            function restoreSelection() {
              keyboardNavigating = false
              var selected = model.findIndex(function(option) { return root.isSelected(option) })
              currentIndex = selected >= 0 || !search.text || count === 0 ? selected : 0
            }
            onModelChanged: restoreSelection()

            HoverHandler {
              id: listHover
              onHoveredChanged: if (hovered) list.keyboardNavigating = false
              onPointChanged: if (hovered) list.keyboardNavigating = false
            }

            QQC.ScrollBar.vertical: QQC.ScrollBar {
              id: scrollbar
              objectName: "audioDropdownScrollBar"
              visible: list.overflows
              policy: list.overflows ? QQC.ScrollBar.AlwaysOn : QQC.ScrollBar.AlwaysOff
              width: Style.space(8)
              contentItem: Rectangle {
                radius: width / 2
                color: Util.alpha(root.foreground, scrollbar.active ? 0.65 : 0.35)
              }
            }

            Keys.onPressed: function(event) {
              var key = event.key
              if (key === Qt.Key_Escape) menu.dismiss()
              else if (key === Qt.Key_Up || event.text === "k") {
                if (currentIndex <= 0 && root.searchable) search.forceActiveFocus()
                else menu.move(-1)
              } else if (key === Qt.Key_Down || event.text === "j") menu.move(1)
              else if (key === Qt.Key_Home) { if (count > 0) currentIndex = 0 }
              else if (key === Qt.Key_End) { if (count > 0) currentIndex = count - 1 }
              else if (key === Qt.Key_PageUp) menu.move(-Math.max(1, Math.floor(height / root.popupRowHeight)))
              else if (key === Qt.Key_PageDown) menu.move(Math.max(1, Math.floor(height / root.popupRowHeight)))
              else if (key === Qt.Key_Return || key === Qt.Key_Enter || key === Qt.Key_Space) {
                if (currentIndex >= 0 && currentIndex < count) root.commit(model[currentIndex])
              } else if (root.searchable && event.text === "/") search.forceActiveFocus()
              else return
              keyboardNavigating = true
              event.accepted = true
            }

            delegate: Rectangle {
              id: optionRow
              required property var modelData
              required property int index
              readonly property bool selected: root.isSelected(modelData)
              readonly property bool action: !!modelData && modelData.action === true
              readonly property bool hot: list.keyboardNavigating
                ? list.activeFocus && ListView.isCurrentItem : list.hoveredIndex === index
              x: list.optionX
              width: list.optionWidth
              height: root.popupRowHeight
              radius: Style.cornerRadius
              color: hot ? Style.hoverFillFor(root.foreground, root.accent) : "transparent"
              border.width: hot ? Style.hoverBorderWidth : 0
              border.color: Style.hoverBorderFor(root.foreground, root.accent)
              Accessible.role: root.multiple ? Accessible.CheckBox : Accessible.ListItem
              Accessible.name: optionText.text
              Accessible.checkable: root.multiple
              Accessible.checked: selected
              Accessible.selected: selected
              Accessible.onPressAction: root.commit(modelData)

              Text {
                id: optionText
                textFormat: Text.PlainText
                anchors.left: parent.left
                anchors.right: marker.left
                anchors.verticalCenter: parent.verticalCenter
                anchors.leftMargin: Style.space(10)
                anchors.rightMargin: Style.space(6)
                text: root.optionLabel(optionRow.modelData)
                color: optionRow.action ? root.accent : root.foreground
                font.family: root.fontFamily
                font.pixelSize: Style.font.body
                font.bold: optionRow.selected
                elide: Text.ElideRight
              }

              Text {
                id: marker
                textFormat: Text.PlainText
                anchors.right: parent.right
                anchors.rightMargin: Style.space(8)
                anchors.verticalCenter: parent.verticalCenter
                width: Style.space(16)
                horizontalAlignment: Text.AlignHCenter
                text: optionRow.selected ? "✓" : (root.multiple ? "□" : (optionRow.action ? "↵" : ""))
                color: optionRow.selected ? Style.selectedStateColor(root.foreground, root.accent)
                  : Qt.darker(root.foreground, 1.5)
                font.family: root.fontFamily
                font.pixelSize: Style.font.body
              }

              TapHandler {
                cursorShape: Qt.PointingHandCursor
                onTapped: {
                  list.currentIndex = optionRow.index
                  root.commit(optionRow.modelData)
                }
              }
              PanelToolTip {
                visible: hot && !list.keyboardNavigating && optionText.truncated && !list.moving
                text: optionText.text
              }
            }
          }
        }
      }
    }
  }
}
