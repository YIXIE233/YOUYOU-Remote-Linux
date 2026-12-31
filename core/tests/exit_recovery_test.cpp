// Pure worker decisions, without a peer, decoder or real-time waits.
#undef NDEBUG
#include "super_screen_state.hpp"
#include <cassert>
#include <cstdio>
#include <optional>
#include <string_view>

using namespace uu;
using Action = SuperScreenExit::PostAction;
using Result = ExitResult;

static void screens() {
    const Json list=Json::array({{{"id",0},{"type",0}},{{"id",4},{"type",1}},{{"id",9},{"type",2}}});
    const Json update={{"screen",-1},{"omitted",true},{"screens",list}};
    assert(currentScreen(update,false)==0);
    SuperScreenState state;
    assert(!state.needsSuperScreenQuit(screenType(list,0)));
    assert(!state.needsSuperScreenQuit(screenType(list,4)));
    assert(state.needsSuperScreenQuit(screenType(list,9)));
    // The cached ID 9 disappeared or was reused for an ordinary display.
    const Json physical=Json::array({{{"id",9},{"type",0}}});
    assert(!state.needsSuperScreenQuit(screenType(physical,9)));
    assert(!state.needsSuperScreenQuit(screenType(physical,-1)));
    const Json omitted={{"screen",-1},{"omitted",true},{"screens",physical}};
    assert(currentScreen(omitted,false)==-1 && currentScreen(omitted,true)==0);
    for(int target:{-1,7,9}) {
        const PendingScreen enter{3,8000,target,ScreenAction::EnterSuper};
        state.sent(enter.id,enter.action);
        assert(state.needsSuperScreenQuit(0));
        state.rejected(enter.id);
        assert(!enter.arrived(target,0) && !enter.arrived(-1,-1));
        assert(enter.arrived(9,2));
    }
    const PendingScreen select{4,8000,0,ScreenAction::QuitSuper};
    state.sent(select.id,select.action);
    assert(!state.needsSuperScreenQuit(0));
    assert(state.needsSuperScreenQuit(2));
    assert(select.arrived(0,0) && !select.arrived(0,2));
}

static void uncertainEnter() {
    SuperScreenState state;
    std::optional<PendingScreen> pending=PendingScreen{3,8000,-1,ScreenAction::EnterSuper};
    state.sent(pending->id,pending->action);
    if(8000>=pending->deadline)pending.reset();
    state.screens(0);
    assert(!pending && state.needsSuperScreenQuit(0));
    state.sent(4,ScreenAction::EnterSuper);
    state.rejected(4);
    assert(state.needsSuperScreenQuit(0));

    SuperScreenExit exit{8,3,3500,Action::Disconnect,false,"",false};
    assert(exit.screens(2,2)==Result::Waiting && exit.screens(3,0)==Result::Waiting);
    assert(exit.ack(3,7,false)==Result::Waiting && exit.screens(3,0)==Result::Waiting);
    auto noAck=exit;
    assert(noAck.tick(3500)==Result::Timeout);
    assert(exit.ack(3,8,false)==Result::Waiting);
    assert(exit.screens(3,0)==Result::Confirmed);
    auto observed=noAck;
    assert(observed.screens(3,2)==Result::Waiting && observed.screens(3,0)==Result::Confirmed);

    auto failed=state;
    failed.rejected(3);
    assert(!failed.needsSuperScreenQuit(0));
    state.sent(9,ScreenAction::QuitSuper);
    state.screens(-1);
    assert(state.needsSuperScreenQuit(-1));
    state.screens(0);
    assert(!state.needsSuperScreenQuit(0));
}

static void recovery() {
    const SuperScreenExit start{8,3,3500,Action::Disconnect,true,"pc",true};
    auto known=start;
    assert(known.tick(1640)==Result::Waiting); // Observed Windows DXGI display switch.
    assert(known.screens(3,0)==Result::Confirmed);
    auto exit=start;
    assert(std::string_view(exitRecoveryNotice(Result::Unavailable))=="电脑屏幕恢复未确认，请检查电脑显示");
    assert(exit.screens(3,2)==Result::Waiting && exit.screens(3,-1)==Result::Waiting);
    assert(exit.screens(3,0)==Result::Confirmed);
    assert(std::string_view(exitRecoveryNotice(Result::Confirmed)).empty());

    exit=start;
    assert(exit.ack(3,8,false)==Result::Waiting && exit.acknowledged);
    assert(exit.tick(3499)==Result::Waiting);
    assert(exit.screens(3,0)==Result::Confirmed);
    exit=start;
    assert(exit.ack(3,8,false)==Result::Waiting);
    assert(exit.tick(3500)==Result::AckNoScreens);
    assert(std::string_view(exitRecoveryNotice(Result::AckNoScreens))=="电脑屏幕恢复未确认，请检查电脑显示");

    exit=start;
    assert(exit.ack(3,8,true)==Result::Failed);
    assert(std::string_view(exitRecoveryNotice(Result::Failed))=="电脑屏幕恢复失败，请检查电脑显示");
    exit=start;
    exit.repeat(Action::Disconnect);
    assert(exit.postAction==Action::Disconnect && exit.deadline==3500 && exit.requestId==8);
    exit.repeat(Action::Logout);
    exit.repeat(Action::Disconnect);
    assert(exit.postAction==Action::Logout && exit.restoreSound && exit.restoreSoundDeviceId=="pc");
    assert(exit.ack(3,7,true)==Result::Waiting && !exit.acknowledged);
    ++exit.generation;
    assert(exit.ack(3,8,true)==Result::Waiting && exit.ack(3,8,false)==Result::Waiting);
    assert(!exit.acknowledged && exit.screens(3,0)==Result::Waiting);
    assert(exit.tick(3499)==Result::Waiting && exit.tick(3500)==Result::Timeout);
    assert(std::string_view(exitRecoveryNotice(Result::Timeout))=="电脑屏幕恢复未确认，请检查电脑显示");
}

static void autoEnter() {
    AutoSuperScreen pref;
    assert(!pref.shouldEnter(false,true,0));
    pref={true};
    assert(!pref.shouldEnter(true,true,0) && !pref.shouldEnter(false,true,1));
    assert(!pref.shouldEnter(false,false,0) && !pref.shouldEnter(false,true,-1));
    assert(!pref.attempted && pref.shouldEnter(false,true,0));
    assert(!pref.shouldEnter(false,true,0));
    pref={true};
    assert(!pref.shouldEnter(false,true,2) && pref.attempted);
    assert(!pref.shouldEnter(false,true,0));
    pref={true};
    pref.userExited=true;
    assert(!pref.shouldEnter(false,true,0) && !pref.attempted);
}

int main() {
    screens();
    uncertainEnter();
    recovery();
    autoEnter();
    std::puts("exit_recovery_test ok");
}
