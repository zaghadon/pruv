<?php

use App\Http\Controllers\MemberReportController;
use Illuminate\Support\Facades\Route;

Route::middleware(['auth', 'role:librarian'])->prefix('staff')->group(function () {
    Route::livewire('members', 'pages::staff.members')->name('staff.members');
    Route::get('holds/{hold}/report', MemberReportController::class)->name('staff.report');
});
