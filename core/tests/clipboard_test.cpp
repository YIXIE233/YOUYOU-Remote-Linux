// Run build/clipboard_test with YY_TESTS enabled.
#undef NDEBUG
#include "input_admission.hpp"
#include "quality_rpc.hpp"
#include <cassert>
#include <cstdlib>
#include <stdexcept>

using namespace uu;
static void var(Bytes &b,uint64_t n){
    while(n>127){b.push_back(uint8_t(n)|128);n>>=7;}
    b.push_back(uint8_t(n));
}
static Bytes field(unsigned tag,const Bytes &body){
    Bytes b;var(b,tag*8+2);var(b,body.size());b.insert(b.end(),body.begin(),body.end());return b;
}
static Bytes operator+(Bytes a,const Bytes &b){a.insert(a.end(),b.begin(),b.end());return a;}
static Bytes bytes(const std::string &text){return {text.begin(),text.end()};}
static Bytes rpc(unsigned tag,const Bytes &body,const Bytes &header={8,7}){
    return field(tag==5?22:21,field(1,header)+field(tag,body));
}
static Bytes fragment(unsigned tag,const std::string &text,bool more,uint8_t id=1){
    auto body=Bytes{8,id}+field(2,bytes(text));
    if(more)body=body+Bytes{24,1};
    return tag==17?field(17,body):rpc(10,body);
}
static ClipboardPacket packet(const Bytes &wire){
    auto p=parseClipboardPacket(wire.data(),wire.size());
    assert(p);return *p;
}
static void environment(const char *name,const char *value){
#ifdef _WIN32
    assert(_putenv_s(name,value)==0);
#else
    assert(setenv(name,value,1)==0);
#endif
}
static void probes(){
    environment("YY_CLIPBOARD","1");
    environment("YY_CLIP_PROBE","none");
    const auto options=[] {return connectOptions(2944,1840,60,6,8,true);};
    const auto base=options();
    assert(base==Bytes({8,1,16,255,255,255,255,255,255,255,255,255,1})+
        field(3,Bytes{8,2,16,6,24,1,32,4}+field(5,{8,128,23,16,176,14})+
            field(6,{8,128,23,16,176,14})+Bytes{80,0,88,60,64,128,164,232,3})+
        field(4,{8,60,16,2,24,128,23,32,176,14})+Bytes({64,2}));
    for(std::string mode:{"none","opt","echo","both","invalid"}){
        environment("YY_CLIP_PROBE",mode.c_str());
        const auto probe=clipboardProbe();
        assert(probe.enabled && probe.options==(mode=="opt" || mode=="both"));
        assert(probe.echo==(mode=="echo" || mode=="both"));
        assert(options()==(probe.options?base+field(11,{64,3}):base));
    }
    environment("YY_CLIP_PROBE","both");
    environment("YY_CLIPBOARD","0");
    assert(!clipboardProbe().enabled && !clipboardProbe().echo && options()==base);
    const auto request=clipboardEchoRequest(7),response=clipboardEchoResponse(9,7);
    assert(request==Bytes({8,7,26,6,8,0,34,2,64,3}));
    assert(response==Bytes({8,9})+field(3,Bytes{8,1}+field(2,bytes("{\"seq\":7}"))+field(4,{64,3})));
    for(auto wire:{request,Bytes{8,7,26,4,34,2,64,3}}){
        assert(parseEchoRequestSeq(wire.data(),wire.size())==7);
        assert(parseEchoClipboardSupported(wire.data(),wire.size()));
    }
    assert(!parseEchoRequestSeq(response.data(),response.size()));
    assert(parseEchoClipboardSupported(response.data(),response.size()));
    assert(!parseEchoClipboardSupported(response.data(),response.size()-1));
    assert(isPeerInputCommand("clipboard-set") && isPeerInputCommand("clipboard-ack"));
}
static void plain(){
    uint64_t seq=100;
    ClipboardReceiver receiver;
    auto input=[&](const Bytes &wire,int64_t now=1){return receiver.receive(packet(wire),now,seq);};
    const std::string text="中文\r\n😀";
    auto p=packet(clipboardSyncTextRpc(300,text));
    assert(p.main==21 && p.field==10 && p.id==300 && p.header==Bytes({8,172,2}));
    assert(p.body==Bytes({8,1})+field(2,bytes(text)));
    assert(receiver.receive(p,1,seq).text==text);
    for(unsigned status:{1,2}){
        const auto ack=clipboardTextAckRpc(1,p.header,status);
        const auto decoded=parseTextRpcAck(ack.data(),ack.size());
        assert(decoded && decoded->status==status && decoded->requestId==300);
        assert(ack==Bytes({8,1})+field(22,field(1,p.header)+field(6,{8,uint8_t(status)})));
    }
    const std::string full(maxClipboardText,'a');
    assert(input(clipboardSyncTextRpc(9,full)).text==full);
    for(auto bad:{full+"x",std::string("a\0b",3),std::string("\xc0\x80"),std::string("\xed\xa0\x80"),std::string("\xf4\x90\x80\x80")}){
        try{clipboardSyncTextRpc(5,bad);assert(false);}catch(const std::invalid_argument &){}
        assert(input(fragment(10,bad,false)).status==2);
    }
    assert(!clipboardTextRpc(1,std::string(2048,'x')).empty());
    try{clipboardTextRpc(1,std::string(2049,'x'));assert(false);}catch(const std::invalid_argument &){}
    const auto parts=clipboardChunks(std::string(8191,'a')+text);
    assert(parts.size()==2 && parts.front().size()==8191 && parts.back()==text);
    assert(!input(fragment(17,text.substr(0,1),true)).text);
    assert(!input(fragment(10,"rpc\xf0\x9f",true)).text);
    assert(input(fragment(17,text.substr(1),false)).text==text);
    assert(input(fragment(10,"\x98\x80",false)).text=="rpc😀");
    assert(!input(clipboardSyncTextRpc(3,"one",true)).text);
    assert(input(clipboardSyncTextRpc(4,"two")).text=="onetwo");
    assert(!input(fragment(17,"old",true,9)).text);
    assert(input(fragment(17,"new",false,8)).text=="new");
    for(auto tag:{17,10}){
        assert(!input(fragment(tag,"old",true),1).text);
        assert(input(fragment(tag,"new",false),5001).text=="new");
        assert(!input(fragment(tag,full,true)).text);
        assert(input(fragment(tag,"x",false)).status==2);
        for(int i=0;i<32;++i)assert(!input(fragment(tag,"x",true)).text);
        assert(input(fragment(tag,"x",false)).status==2);
        assert(input(fragment(tag,"ok",false)).text=="ok");
    }
    assert(input(fragment(10,"ignored",false,13)).status==2);
}
static void rich(){
    const Bytes unicode{0x2d,0x4e,0x3d,0xd8,0,0xde,0,0};
    assert(decodeClipboardUnicode(unicode)=="中😀");
    for(auto bad:{Bytes{1},Bytes{0,0,1,0},Bytes{0,216},Bytes{0,220},Bytes{0,216,1,0},Bytes(2*maxClipboardText+4,1)})
        assert(!decodeClipboardUnicode(bad));
    ClipboardReceiver receiver;
    uint64_t seq=30;
    auto input=[&](const Bytes &wire){return receiver.receive(packet(wire),1,seq);};
    auto offer=[&](const Bytes &formats){return input(rpc(9,field(1,formats)));};
    assert(offer(field(1,{8,8})).replies.size()==1 && !receiver.rich.request);
    auto result=offer(field(1,{8,13}));
    assert(result.replies.size()==2 && receiver.rich.unicode);
    auto ask=packet(result.replies.back());
    auto key=bytes(receiver.rich.key);
    assert(ask.body==field(2,Bytes{8,13}+field(2,key)+field(3,bytes("CF_UNICODETEXT"))));
    auto block=[&](uint8_t index,const Bytes &data){
        return input(rpc(9,field(3,field(1,key)+Bytes{16,index}+field(3,data))));
    };
    auto confirm=[&](uint8_t count){return input(rpc(5,field(2,Bytes{8,1}+field(2,key)+Bytes{24,count}),ask.header));};
    assert(block(2,{unicode.begin()+3,unicode.end()}).replies.size()==1);
    assert(!confirm(2).text);
    assert(block(1,{unicode.begin(),unicode.begin()+3}).text=="中😀");
    assert(!block(1,unicode).text);
    ask=packet(offer(field(1,field(2,bytes("public.utf8-plain-text")))).replies.back());
    key=bytes(receiver.rich.key);
    assert(!block(0,bytes("文本")).text);
    assert(confirm(1).text=="文本");
}
int main(){probes();plain();rich();}
