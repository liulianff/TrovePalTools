package {
    import flash.display.*;
    import flash.events.Event;
    import flash.events.MouseEvent;
    import flash.external.ExternalInterface;
    import flash.text.TextField;
    import flash.utils.getDefinitionByName;

    // Inserted only into a disposable, hash-matched preview copy.
    public class TrovePalHostScene extends MovieClip {
        public function TrovePalHostScene() {
            addEventListener(Event.ENTER_FRAME, setup);
        }
        private function setup(e:Event):void {
            removeEventListener(Event.ENTER_FRAME, setup);
            var ui:Object = parent;
            var spec:String="TROVEPAL_HIDDEN";
            if(spec.length && spec.indexOf("TROVEPAL_")!=0) {
                hidden=spec.split("|");
                applyVisibility(parent);
                parent.addEventListener(Event.ADDED, added, true);
                if(name=="royalescorecard") addEventListener(Event.ENTER_FRAME, royal);
            }
            var kind:Class;
            if (name=="inventory" || name=="charsheet" || name=="marketplace" || name=="tinyquestui") {
                icons = "TROVEPAL_LOCAL_ICONS".split("|");
                parent.addEventListener(MouseEvent.CLICK, clicked, true);
                addEventListener(Event.ENTER_FRAME, refresh);
            }
            if (name == "tooltip" || name == "worldtooltip") {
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
            } else if (name == "inventory") {
                ui.btn_bag_0.visible=ui.btn_bag_1.visible=ui.btn_bag_2.visible=true;
                kind = getDefinitionByName("com.kiwi.Core.KiwiComponent") as Class;
                addChild(new kind());
            }
        }
        private var hidden:Array;
        private function added(event:Event):void {
            var child:DisplayObject=event.target as DisplayObject;
            if(child && hidden.indexOf(child.name)>=0) child.visible=false;
        }
        private function applyVisibility(box:DisplayObjectContainer):void {
            for(var k:int=0;k<box.numChildren;k++){
                var child:DisplayObject=box.getChildAt(k);
                if(hidden.indexOf(child.name)>=0) child.visible=false;
                if(child is DisplayObjectContainer)applyVisibility(child as DisplayObjectContainer);
            }
        }
        private function royal(event:Event):void {
            var clip:MovieClip=parent as MovieClip;
            if(clip && clip.currentFrame>=21 && clip.getChildByName("pvpLootboxRoyale")){
                clip.getChildByName("pvpLootboxRoyale").visible=true;
                removeEventListener(Event.ENTER_FRAME,royal);
            }
        }
        private var icons:Array;
        private var frames:int;
        private var lastPage:int = -1;

        private function paint(box:DisplayObjectContainer,id:int,x:int,y:int,size:int):void {
            if (!box || !icons[id] || box.getChildByName("localItem")) return;
            var icon:Shape = new Shape();
            icon.name = "localItem";
            var data:String = icons[id];
            for (var i:int=0; i+12<=data.length; i+=12) {
                icon.graphics.beginFill(parseInt(data.substr(i+6,6),16));
                icon.graphics.drawRect(parseInt(data.substr(i,2),16),parseInt(data.substr(i+2,2),16),parseInt(data.substr(i+4,2),16),1.02);
                icon.graphics.endFill();
            }
            icon.x=x; icon.y=y;
            icon.scaleX=icon.scaleY=size/24;
            box.addChild(icon);
        }
        private function listings(box:DisplayObjectContainer,depth:int):void {
            if(!box || depth>6) return;
            for(var i:int=0;i<box.numChildren;i++) {
                var entry:Object=box.getChildAt(i);
                if("listingIcon" in entry && "itemId" in entry) {
                    var id:int=int(entry.itemId)%5;
                    paint(entry as DisplayObjectContainer,id,43,28,64);
                } else if(entry is DisplayObjectContainer) listings(entry as DisplayObjectContainer,depth+1);
            }
        }
        private function refresh(e:Event):void {
            var ui:Object=parent;
            if(!ui) return;
            if(name=="marketplace") {
                if(ui.buyListingsView && ui.buyListingsView.visible && ++frames%4==0)
                    listings(ui.buyListingsView,0);
            } else if(name=="charsheet") {
                paint(ui.gearWeapon,4,-28,-28,56);
            } else if(name=="tinyquestui" && ui.rowView) {
                var row:Object=ui.rowView.getRow(0,0);
                if(row) paint(row as DisplayObjectContainer,1,32,38,36);
            } else if(name=="inventory" && ui.slots) {
                var page:int=ui.selectedBag;
                for(var i:int=0;i<2;i++) {
                    var slot:DisplayObjectContainer=ui.slots.getChildByName("slot_"+i) as DisplayObjectContainer;
                    if(!slot)continue;
                    var old:DisplayObject=slot.getChildByName("localItem");
                    if(old && page!=lastPage)slot.removeChild(old);
                    paint(slot,(page*2+i)%5,-19,-24,38);
                }
                lastPage=page;
            }
        }
        private function clicked(e:MouseEvent):void {
            var ui:Object=parent;
            var target:Object=e.target;
            while(target && target!=ui){
                if(name=="inventory" && target.name.indexOf("slot_")==0){
                    ExternalInterface.call("Local.SelectSlot",int(target.name.substr(5))+int(ui.selectedBag)*50);
                    return;
                }
                if(name=="marketplace" && "listingIcon" in target) {
                    ExternalInterface.call("Local.SelectListing",target.itemId);
                    target.selected = true;
                    return;
                }
                if(name=="charsheet" && (target==ui.btn_stats || target==ui.gearWeapon)){
                    ExternalInterface.call("Local.Character",target==ui.gearWeapon);
                    return;
                }
                if(name=="tinyquestui" && "instanceId" in target){
                    ExternalInterface.call("Local.Quest",target.instanceId);
                    return;
                }
                target=target.parent;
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
            g.lineStyle(2,0x8cecff);
            g.beginFill(0x1889c0);
            g.moveTo(20,2); g.lineTo(38,20); g.lineTo(20,38); g.lineTo(2,20); g.lineTo(20,2);
            g.endFill();
            g.beginFill(0x52d8ef);
            g.moveTo(20,2); g.lineTo(38,20); g.lineTo(20,20); g.lineTo(20,2);
            g.endFill();
        }
    }
}
