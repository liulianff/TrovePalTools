package {
    import flash.display.*;
    import flash.events.Event;
    import flash.events.MouseEvent;
    import flash.external.ExternalInterface;
    import flash.text.TextField;
    import flash.text.TextFieldAutoSize;
    import flash.text.TextFormat;
    import flash.utils.getDefinitionByName;

    // Inserted only into a disposable, hash-matched preview copy.
    public class TrovePalHostScene extends MovieClip {
        private var hidden:Array;
        private var icons:Array;
        private var frames:int;
        private var lastPage:int = -1;
        private var slotIconMap:Object = {};
        private var listingIconMap:Object = {};
        private var gearIconMap:Object = { gearWeapon: 4, gearHat: -1, gearFace: -1 };
        private var tooltipBox:Sprite;
        private var dragFrom:int = -1;
        private var dragStartX:Number = 0;
        private var dragStartY:Number = 0;
        private var dragging:Boolean = false;
        private var dragGhost:Shape;
        private var suppressClick:Boolean = false;

        public function TrovePalHostScene() {
            addEventListener(Event.ENTER_FRAME, setup);
        }

        private function setup(e:Event):void {
            removeEventListener(Event.ENTER_FRAME, setup);
            var ui:Object = parent;
            var spec:String = "TROVEPAL_HIDDEN";
            if (spec.length && spec.indexOf("TROVEPAL_") != 0) {
                hidden = spec.split("|");
                applyVisibility(parent);
                parent.addEventListener(Event.ADDED, added, true);
                if (name == "royalescorecard") addEventListener(Event.ENTER_FRAME, royal);
            }
            var kind:Class;
            if (name == "inventory" || name == "charsheet" || name == "marketplace" || name == "tinyquestui" || name == "tooltip" || name == "worldtooltip") {
                icons = "TROVEPAL_LOCAL_ICONS".split("|");
                if (ExternalInterface.available) {
                    try {
                        ExternalInterface.addCallback("Local.ShowTooltip", showTooltip);
                        ExternalInterface.addCallback("Local.HideTooltip", hideTooltip);
                        ExternalInterface.addCallback("Local.SetSlotIcon", setSlotIcon);
                        ExternalInterface.addCallback("Local.SetListingIcon", setListingIcon);
                        ExternalInterface.addCallback("Local.SetGearIcon", setGearIcon);
                        ExternalInterface.addCallback("Local.SetTooltipTitle", setTooltipTitle);
                    } catch (err:Error) {
                    }
                }
            }
            if (name == "inventory" || name == "charsheet" || name == "marketplace" || name == "tinyquestui") {
                parent.addEventListener(MouseEvent.CLICK, clicked, true);
                addEventListener(Event.ENTER_FRAME, refresh);
            }
            if (name == "inventory") {
                parent.addEventListener(MouseEvent.MOUSE_DOWN, onDragDown, true);
                parent.addEventListener(MouseEvent.MOUSE_MOVE, onDragMove, true);
                parent.addEventListener(MouseEvent.MOUSE_UP, onDragUp, true);
                if (ui.btn_bag_0) ui.btn_bag_0.visible = true;
                if (ui.btn_bag_1) ui.btn_bag_1.visible = true;
                if (ui.btn_bag_2) ui.btn_bag_2.visible = true;
                kind = getDefinitionByName("com.kiwi.Core.KiwiComponent") as Class;
                addChild(new kind());
            } else if (name == "tooltip" || name == "worldtooltip") {
                ui.displayName = "Crystal Blade";
            } else if (name == "pressstart" && !ui.accountNameText) {
                var field:TextField = new TextField();
                field.textColor = 0xffffff;
                field.width = 240;
                field.x = field.y = 16;
                ui.accountNameText = field;
                ui.addChild(field);
            } else if (name == "npcstore") {
                if (!ui.walletStackList) {
                    kind = getDefinitionByName("_kiwi.Controls.StackList") as Class;
                    ui.walletStackList = new kind();
                    ui.addChild(ui.walletStackList);
                }
                if (!ui.showAllCurrencyIcon) ui.showAllCurrencyIcon = new MovieClip();
            }
        }

        private function added(event:Event):void {
            var child:DisplayObject = event.target as DisplayObject;
            if (child && hidden.indexOf(child.name) >= 0) child.visible = false;
        }

        private function applyVisibility(box:DisplayObjectContainer):void {
            for (var k:int = 0; k < box.numChildren; k++) {
                var child:DisplayObject = box.getChildAt(k);
                if (hidden.indexOf(child.name) >= 0) child.visible = false;
                if (child is DisplayObjectContainer) applyVisibility(child as DisplayObjectContainer);
            }
        }

        private function royal(event:Event):void {
            var clip:MovieClip = parent as MovieClip;
            if (clip && clip.currentFrame >= 21 && clip.getChildByName("pvpLootboxRoyale")) {
                clip.getChildByName("pvpLootboxRoyale").visible = true;
                removeEventListener(Event.ENTER_FRAME, royal);
            }
        }

        private function clearIcon(box:DisplayObjectContainer):void {
            if (!box) return;
            var old:DisplayObject = box.getChildByName("localItem");
            if (old) box.removeChild(old);
        }

        private function paint(box:DisplayObjectContainer, id:int, x:int, y:int, size:int):void {
            if (!box || !icons || id < 0 || id >= icons.length || !icons[id]) return;
            if (box.getChildByName("localItem")) return;
            var icon:Shape = new Shape();
            icon.name = "localItem";
            var data:String = icons[id];
            for (var i:int = 0; i + 12 <= data.length; i += 12) {
                icon.graphics.beginFill(parseInt(data.substr(i + 6, 6), 16));
                icon.graphics.drawRect(parseInt(data.substr(i, 2), 16), parseInt(data.substr(i + 2, 2), 16), parseInt(data.substr(i + 4, 2), 16), 1.02);
                icon.graphics.endFill();
            }
            icon.x = x;
            icon.y = y;
            icon.scaleX = icon.scaleY = size / 24;
            box.addChild(icon);
        }

        private function setSlotIcon(localIdx:int, iconIdx:int):void {
            var ui:Object = parent;
            if (!ui || !ui.slots || localIdx < 0 || localIdx >= 50) return;
            slotIconMap[localIdx] = iconIdx;
            var slot:DisplayObjectContainer = ui.slots.getChildByName("slot_" + localIdx) as DisplayObjectContainer;
            if (!slot) return;
            clearIcon(slot);
            if (iconIdx >= 0) {
                paint(slot, iconIdx, -19, -24, 38);
            }
        }

        private function setListingIcon(listingId:String, iconIdx:int):void {
            listingIconMap[listingId] = iconIdx;
        }

        private function setGearIcon(slotName:String, iconIdx:int):void {
            var ui:Object = parent;
            if (!ui || !(slotName in ui)) return;
            gearIconMap[slotName] = iconIdx;
            var box:DisplayObjectContainer = ui[slotName] as DisplayObjectContainer;
            if (!box) return;
            clearIcon(box);
            if (iconIdx >= 0) {
                paint(box, iconIdx, -28, -28, 56);
            }
        }

        private function setTooltipTitle(title:String):void {
            var ui:Object = parent;
            if (ui && (name == "tooltip" || name == "worldtooltip")) {
                ui.displayName = title;
            }
        }

        private function showTooltip(title:String, rarity:String, color:uint, desc:String, stats:String, x:Number, y:Number):void {
            var ui:DisplayObjectContainer = parent;
            if (!ui) return;
            hideTooltip();
            var box:Sprite = new Sprite();
            box.name = "localTooltip";
            box.mouseEnabled = false;
            box.mouseChildren = false;

            var tfTitle:TextField = new TextField();
            tfTitle.defaultTextFormat = new TextFormat("_sans", 13, color, true);
            tfTitle.autoSize = TextFieldAutoSize.LEFT;
            tfTitle.text = title || "";
            tfTitle.x = 8;
            tfTitle.y = 6;

            var tfRarity:TextField = new TextField();
            tfRarity.defaultTextFormat = new TextFormat("_sans", 10, 0xb8c7dc);
            tfRarity.autoSize = TextFieldAutoSize.LEFT;
            tfRarity.text = rarity || "";
            tfRarity.x = 8;
            tfRarity.y = tfTitle.y + tfTitle.height;

            var tfDesc:TextField = new TextField();
            tfDesc.defaultTextFormat = new TextFormat("_sans", 10, 0xdfe6f0);
            tfDesc.wordWrap = true;
            tfDesc.width = 200;
            tfDesc.autoSize = TextFieldAutoSize.LEFT;
            tfDesc.text = desc || "";
            tfDesc.x = 8;
            tfDesc.y = tfRarity.y + tfRarity.height + 3;

            var tfStats:TextField = new TextField();
            tfStats.defaultTextFormat = new TextFormat("_sans", 10, 0x7ce8a0, true);
            tfStats.autoSize = TextFieldAutoSize.LEFT;
            tfStats.text = stats || "";
            tfStats.x = 8;
            tfStats.y = tfDesc.y + tfDesc.height + 4;

            var w:Number = Math.max(180, Math.min(240, Math.max(tfTitle.width, tfStats.width) + 18));
            var h:Number = tfStats.y + tfStats.height + 8;

            var g:Graphics = box.graphics;
            g.lineStyle(1.5, color, 0.95);
            g.beginFill(0x101824, 0.94);
            g.drawRoundRect(0, 0, w, h, 6, 6);
            g.endFill();

            box.addChild(tfTitle);
            box.addChild(tfRarity);
            box.addChild(tfDesc);
            box.addChild(tfStats);

            var sx:Number = x + 16;
            var sy:Number = y + 10;
            if (ui.stage) {
                if (sx + w > ui.stage.stageWidth - 4) sx = Math.max(4, x - w - 12);
                if (sy + h > ui.stage.stageHeight - 4) sy = Math.max(4, ui.stage.stageHeight - h - 4);
            }
            box.x = sx;
            box.y = sy;
            tooltipBox = box;
            ui.addChild(box);
        }

        private function hideTooltip():void {
            if (tooltipBox && tooltipBox.parent) {
                tooltipBox.parent.removeChild(tooltipBox);
            }
            tooltipBox = null;
        }

        private function slotFromTarget(target:Object):int {
            var ui:Object = parent;
            while (target && target != ui) {
                if (target.name && target.name.indexOf("slot_") == 0) {
                    return int(target.name.substr(5));
                }
                target = target.parent;
            }
            return -1;
        }

        private function onDragDown(e:MouseEvent):void {
            if (name != "inventory" || !parent) return;
            var localIdx:int = slotFromTarget(e.target);
            if (localIdx < 0) return;
            var ui:Object = parent;
            dragFrom = localIdx + int(ui.selectedBag) * 50;
            dragStartX = parent.mouseX;
            dragStartY = parent.mouseY;
            dragging = false;
        }

        private function onDragMove(e:MouseEvent):void {
            if (dragFrom < 0 || !parent) return;
            var dx:Number = parent.mouseX - dragStartX;
            var dy:Number = parent.mouseY - dragStartY;
            if (!dragging && (dx * dx + dy * dy > 36)) {
                dragging = true;
                if (!dragGhost) {
                    dragGhost = new Shape();
                    dragGhost.graphics.lineStyle(1.5, 0x8cecff, 0.9);
                    dragGhost.graphics.beginFill(0x1889c0, 0.5);
                    dragGhost.graphics.drawRect(-14, -14, 28, 28);
                    dragGhost.graphics.endFill();
                }
                parent.addChild(dragGhost);
            }
            if (dragging && dragGhost) {
                dragGhost.x = parent.mouseX;
                dragGhost.y = parent.mouseY;
            }
        }

        private function onDragUp(e:MouseEvent):void {
            if (dragFrom < 0) return;
            var fromSlot:int = dragFrom;
            var wasDragging:Boolean = dragging;
            dragFrom = -1;
            dragging = false;
            if (dragGhost && dragGhost.parent) {
                dragGhost.parent.removeChild(dragGhost);
            }
            if (wasDragging && parent) {
                var toLocal:int = slotFromTarget(e.target);
                if (toLocal >= 0) {
                    var ui:Object = parent;
                    var toSlot:int = toLocal + int(ui.selectedBag) * 50;
                    if (toSlot != fromSlot && ExternalInterface.available) {
                        suppressClick = true;
                        ExternalInterface.call("Local.DragDrop", fromSlot, toSlot);
                    }
                }
            }
        }

        private function listings(box:DisplayObjectContainer, depth:int):void {
            if (!box || depth > 6) return;
            for (var i:int = 0; i < box.numChildren; i++) {
                var entry:Object = box.getChildAt(i);
                if ("listingIcon" in entry && "itemId" in entry) {
                    var key:String = String(entry.itemId);
                    var id:int = (key in listingIconMap) ? int(listingIconMap[key]) : (int(entry.itemId) % 5);
                    paint(entry as DisplayObjectContainer, id, 43, 28, 64);
                } else if (entry is DisplayObjectContainer) {
                    listings(entry as DisplayObjectContainer, depth + 1);
                }
            }
        }

        private function refresh(e:Event):void {
            var ui:Object = parent;
            if (!ui) return;
            if (name == "marketplace") {
                if (ui.buyListingsView && ui.buyListingsView.visible && ++frames % 4 == 0) {
                    listings(ui.buyListingsView, 0);
                }
            } else if (name == "charsheet") {
                if (gearIconMap.gearWeapon >= 0) paint(ui.gearWeapon, int(gearIconMap.gearWeapon), -28, -28, 56);
                if (gearIconMap.gearHat >= 0 && ui.gearHat) paint(ui.gearHat, int(gearIconMap.gearHat), -28, -28, 56);
                if (gearIconMap.gearFace >= 0 && ui.gearFace) paint(ui.gearFace, int(gearIconMap.gearFace), -28, -28, 56);
            } else if (name == "tinyquestui" && ui.rowView) {
                var row:Object = ui.rowView.getRow(0, 0);
                if (row) paint(row as DisplayObjectContainer, 1, 32, 38, 36);
            } else if (name == "inventory" && ui.slots) {
                var page:int = ui.selectedBag;
                if (page != lastPage) {
                    for (var c:int = 0; c < 6; c++) {
                        var oldSlot:DisplayObjectContainer = ui.slots.getChildByName("slot_" + c) as DisplayObjectContainer;
                        if (oldSlot) clearIcon(oldSlot);
                    }
                    slotIconMap = {};
                    lastPage = page;
                }
                for (var i:int = 0; i < 2; i++) {
                    var slot:DisplayObjectContainer = ui.slots.getChildByName("slot_" + i) as DisplayObjectContainer;
                    if (!slot) continue;
                    var mapped:int = (i in slotIconMap) ? int(slotIconMap[i]) : ((page * 2 + i) % 5);
                    if (mapped >= 0) paint(slot, mapped, -19, -24, 38);
                }
            }
        }

        private function clicked(e:MouseEvent):void {
            if (suppressClick) {
                suppressClick = false;
                return;
            }
            var ui:Object = parent;
            var target:Object = e.target;
            while (target && target != ui) {
                if (name == "inventory" && target.name.indexOf("slot_") == 0) {
                    ExternalInterface.call("Local.SelectSlot", int(target.name.substr(5)) + int(ui.selectedBag) * 50);
                    return;
                }
                // The original action button dispatches OnPurchaseListing. Do not
                // turn its click into a search, even when the button is disabled.
                if (name == "marketplace" && target.name == "actionButton") return;
                if (name == "marketplace" && "listingIcon" in target) {
                    var button:DisplayObject = target.getChildByName("actionButton");
                    if (button && button.getBounds(target as DisplayObject).contains(target.mouseX, target.mouseY)) return;
                    ExternalInterface.call("Local.SelectListing", target.itemId);
                    target.selected = true;
                    return;
                }
                if (name == "charsheet") {
                    if (target == ui.btn_stats || target == ui.gearWeapon) {
                        ExternalInterface.call("Local.Character", target == ui.gearWeapon);
                        return;
                    }
                    if (ui.gearHat && target == ui.gearHat) {
                        ExternalInterface.call("Local.EquipSlot", "hat");
                        return;
                    }
                    if (ui.gearFace && target == ui.gearFace) {
                        ExternalInterface.call("Local.EquipSlot", "face");
                        return;
                    }
                }
                if (name == "tinyquestui" && "instanceId" in target) {
                    ExternalInterface.call("Local.Quest", target.instanceId);
                    return;
                }
                target = target.parent;
            }
        }

        // Local, generated drag texture. Never fetch a game asset or a URL.
        public static function setTextureForBitmap(image:Bitmap, key:String):void {
            if (key != "preview") throw new ArgumentError("unknown preview texture");
            var icon:Shape = image.parent.getChildByName("localDragIcon") as Shape;
            if (!icon) {
                icon = new Shape();
                icon.name = "localDragIcon";
                image.parent.addChild(icon);
            }
            var g:Graphics = icon.graphics;
            g.clear();
            g.lineStyle(2, 0x8cecff);
            g.beginFill(0x1889c0);
            g.moveTo(20, 2); g.lineTo(38, 20); g.lineTo(20, 38); g.lineTo(2, 20); g.lineTo(20, 2);
            g.endFill();
            g.beginFill(0x52d8ef);
            g.moveTo(20, 2); g.lineTo(38, 20); g.lineTo(20, 20); g.lineTo(20, 2);
            g.endFill();
        }
    }
}
